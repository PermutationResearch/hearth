//! Evaluation-only funding through real HTTP/thread/model entrypoints and a
//! scripted upstream. Each test owns a disposable PostgreSQL database; no paid
//! provider, production team, VM, or credential is used.
use crate::common;

use std::time::Duration;

use axum::http::StatusCode;
use common::TestDb;
use common::harness::Harness;
use hearth_control::db::{MIGRATIONS, migrate_with};
use hearth_control::evaluation_funding::{Funding, Purpose, Scope};
use hearth_control::models::{self, ModelConfig, ModelKind, Models};
use hearth_control::principal::Principal;
use hearth_control::threads::Threads;
use hearth_testmodel::{Reply, ScriptedModel, Usage};
use serde_json::{Value, json};
use uuid::Uuid;

const CALL_BOUND: u64 = 32_000;

fn reply(tokens: u64) -> Reply {
    assert!(tokens > 0);
    Reply::text("done").with_usage(Usage {
        input_tokens: tokens - 1,
        output_tokens: 1,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
    })
}

fn config(url: String) -> ModelConfig {
    ModelConfig {
        name: "chat".into(),
        kind: ModelKind::OpenaiCompatible,
        base_url: url,
        model: "scripted-evaluation".into(),
        key_file: None,
        input_usd_per_mtok: 0.0,
        output_usd_per_mtok: 0.0,
        cache_read_usd_per_mtok: 0.0,
        cache_write_usd_per_mtok: 0.0,
        context_window_tokens: Some(CALL_BOUND),
        max_output_tokens: 256,
        timeout_secs: 10,
        prompt_cache: Some(false),
    }
}

struct World {
    h: Harness,
    server: ScriptedModel,
    config: ModelConfig,
    alice: String,
    bob: String,
}

impl World {
    async fn new(script: Vec<Reply>) -> Self {
        let server = ScriptedModel::start(script).await.unwrap();
        let config = config(server.base_url());
        let configured = config.clone();
        let h = Harness::with_threads(move |pool| {
            let models = Models::from_config(&[configured], Some("chat"), Some("chat"))
                .unwrap()
                .require_evaluation_grants(pool.clone())
                .unwrap();
            Threads::new(pool, models, Duration::from_secs(30))
        })
        .await;
        let admin = h.login("root-admin").await;
        let alice = h.login("alice").await;
        let bob = h.login("bob").await;
        for (route, body) in [
            (
                "/api/v1/teams",
                json!({"slug": "pilot", "name": "Disposable evaluation"}),
            ),
            (
                "/api/v1/teams/pilot/members",
                json!({"email": "alice@example.test", "role": "member"}),
            ),
            (
                "/api/v1/teams/pilot/members",
                json!({"email": "bob@example.test", "role": "member"}),
            ),
        ] {
            let (status, body, _) = h.call("POST", route, Some(&admin), Some(body)).await;
            assert!(status.is_success(), "{route}: {body}");
        }
        let (status, machine, _) = h
            .call(
                "POST",
                "/api/v1/teams/pilot/machines",
                Some(&alice),
                Some(json!({"name": "audit", "image": "ubuntu"})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{machine}");
        Self {
            h,
            server,
            config,
            alice,
            bob,
        }
    }

    async fn call(&self, method: &str, route: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (status, body, _) = self.h.call(method, route, Some(&self.alice), body).await;
        (status, body)
    }

    async fn grant(&self, total: i64, per_thread: i64, lifetime: i64) -> Uuid {
        let (status, body) = self
            .call(
                "POST",
                "/api/v1/teams/pilot/evaluation-grants",
                Some(json!({
                    "machine": "audit", "model": "chat", "token_limit": total,
                    "thread_token_limit": per_thread, "lifetime_secs": lifetime,
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body["id"].as_str().unwrap().parse().unwrap()
    }

    async fn start(&self) -> Uuid {
        self.start_message("Give a concise answer.").await
    }

    async fn start_message(&self, message: &str) -> Uuid {
        let (status, body) = self
            .call(
                "POST",
                "/api/v1/teams/pilot/machines/audit/threads",
                Some(json!({"message": message, "token_budget": 50000})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        self.h.app.threads.idle_for_tests().await;
        body["id"].as_str().unwrap().parse().unwrap()
    }

    async fn send(&self, id: Uuid) {
        let (status, body) = self
            .call(
                "POST",
                &format!("/api/v1/threads/{id}/messages"),
                Some(json!({"text": "Continue."})),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        self.h.app.threads.idle_for_tests().await;
    }

    fn models(&self) -> Models {
        Models::from_config(
            std::slice::from_ref(&self.config),
            Some("chat"),
            Some("chat"),
        )
        .unwrap()
        .require_evaluation_grants(self.h.db.pool.clone())
        .unwrap()
    }

    async fn scope(&self, id: Uuid, purpose: Purpose) -> Scope {
        let (status, thread) = self
            .call("GET", &format!("/api/v1/threads/{id}"), None)
            .await;
        assert_eq!(status, StatusCode::OK, "{thread}");
        let identifier = |field: &str| -> Uuid {
            thread[field]
                .as_str()
                .unwrap_or_else(|| panic!("thread response has no {field}: {thread}"))
                .parse()
                .unwrap_or_else(|error| panic!("invalid {field} in thread response: {error}"))
        };
        Scope {
            thread: id,
            team: identifier("team_id"),
            machine: identifier("machine_id"),
            user: identifier("started_by"),
            purpose,
            eval_run: None,
        }
    }

    async fn eval_run(&self, thread: Uuid, budget: i64) -> Uuid {
        self.eval_candidate(thread, budget, json!({})).await
    }

    async fn eval_candidate(&self, thread: Uuid, budget: i64, candidate: Value) -> Uuid {
        let turn: i64 = self
            .h
            .db
            .connect()
            .await
            .query_one(
                "SELECT min(seq) FROM thread_events WHERE thread_id=$1 AND kind='turn.started'",
                &[&thread],
            )
            .await
            .unwrap()
            .get(0);
        let (status, body) = self
            .call(
                "POST",
                "/api/v1/teams/pilot/evals",
                Some(json!({"name": "security"})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let (status, body) = self
            .call(
                "POST",
                "/api/v1/teams/pilot/evals/security/cases",
                Some(json!({
                    "name": "answer", "thread": thread, "turn": turn, "step": 0,
                    "must_pass": true,
                    "grader": {"answer": {"matches": ["done"], "avoids": []}},
                    "replies": {
                        "pass": [{"text": "done"}],
                        "fail": [{"reply": {"text": "not yet"}, "reason": "answer.missing:0"}]
                    }
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let (status, body) = self
            .call(
                "POST",
                "/api/v1/teams/pilot/evals/security/runs",
                Some(json!({
                    "model": "chat", "mode": "hold", "repeats": 1,
                    "budget_tokens": budget, "candidate": candidate,
                })),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        body["id"].as_str().unwrap().parse().unwrap()
    }

    async fn advance_evals(&self) {
        for _ in 0..16 {
            if self
                .h
                .app
                .threads
                .advance_evals(&self.h.app.control)
                .await
                .unwrap()
                == 0
            {
                return;
            }
        }
        panic!("the finite evaluation fixture did not settle");
    }
}

#[tokio::test]
async fn a_missing_grant_blocks_the_first_thread_request() {
    let w = World::new(vec![reply(100)]).await;
    w.start().await;
    assert_eq!(
        w.server.requests().len(),
        0,
        "no ungranted request may reach upstream"
    );
}

#[tokio::test]
async fn a_missing_thread_limit_is_refused_before_upstream() {
    let w = World::new(vec![reply(100)]).await;
    w.grant(500_000, 50_000, 3600).await;
    let (status, body) = w
        .call(
            "POST",
            "/api/v1/teams/pilot/machines/audit/threads",
            Some(json!({"message": "Do not use an unlimited evaluation thread."})),
        )
        .await;
    assert!(status.is_client_error(), "{status}: {body}");
    assert_eq!(w.server.requests().len(), 0);
}

#[tokio::test]
async fn an_authorized_grant_funds_the_normal_thread_path() {
    let w = World::new(vec![reply(200)]).await;
    w.grant(500_000, 50_000, 3600).await;
    let id = w.start().await;
    assert_eq!(w.server.requests().len(), 1);
    assert_eq!(
        w.server.requests()[0].body["max_tokens"],
        256,
        "the protected route sends its configured output ceiling"
    );
    let (_, thread) = w.call("GET", &format!("/api/v1/threads/{id}"), None).await;
    assert_eq!(thread["tokens_used"], 200, "{thread}");
    assert_eq!(thread["state"], "idle", "{thread}");
    let (status, grants) = w
        .call("GET", "/api/v1/teams/pilot/evaluation-grants", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{grants}");
    assert_eq!(grants[0]["charged_tokens"], 200, "{grants}");
    assert_eq!(grants[0]["pending"], false, "{grants}");
}

#[tokio::test]
async fn a_protected_model_without_server_scope_never_dispatches() {
    let w = World::new(vec![reply(100)]).await;
    w.grant(500_000, 50_000, 3600).await;
    let models = w.models();
    let model = models.get("chat").unwrap();
    let error = model
        .complete("test", "answer", "unscoped:0", &mut |_| {})
        .await
        .unwrap_err();
    assert!(!error.retryable);
    assert_eq!(w.server.requests().len(), 0);
}

#[tokio::test]
async fn the_thread_limit_reserves_the_full_next_call_before_dispatch() {
    let w = World::new(vec![reply(20_000), reply(100)]).await;
    w.grant(500_000, 50_000, 3600).await;
    let id = w.start().await;
    w.send(id).await;
    assert_eq!(
        w.server.requests().len(),
        1,
        "30k remaining cannot admit the next trusted 32k full-call bound"
    );
}

#[tokio::test]
async fn the_grant_total_is_shared_by_independent_threads() {
    let w = World::new(vec![reply(20_000), reply(20_000), reply(100)]).await;
    w.grant(60_000, 50_000, 3600).await;
    for _ in 0..3 {
        w.start().await;
    }
    assert_eq!(
        w.server.requests().len(),
        2,
        "a fresh thread must not reset the aggregate grant allowance"
    );
}

#[tokio::test]
async fn revocation_blocks_a_new_model_attempt() {
    let w = World::new(vec![reply(100)]).await;
    let grant = w.grant(500_000, 50_000, 3600).await;
    let (status, body) = w
        .call(
            "POST",
            &format!("/api/v1/teams/pilot/evaluation-grants/{grant}/revoke"),
            Some(json!({})),
        )
        .await;
    assert!(status.is_success(), "{status}: {body}");
    w.start().await;
    assert_eq!(w.server.requests().len(), 0);
}

#[tokio::test]
async fn expiry_blocks_a_new_model_attempt() {
    let w = World::new(vec![reply(100)]).await;
    w.grant(500_000, 50_000, 1).await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    w.start().await;
    assert_eq!(w.server.requests().len(), 0);
}

#[tokio::test]
async fn another_person_or_model_route_cannot_borrow_the_grant() {
    let w = World::new(vec![reply(100), reply(100)]).await;
    w.grant(500_000, 50_000, 3600).await;
    let id = w.start().await;
    let mut other_person = w.scope(id, Purpose::Turn).await;
    other_person.user = Uuid::new_v4();
    let models = w.models();
    let model = models.get("chat").unwrap();
    let result = models::with_evaluation_scope(
        other_person,
        model.complete("test", "answer", "other-person:0", &mut |_| {}),
    )
    .await;
    assert!(result.is_err());
    let mut changed = w.config.clone();
    changed.model = "a-different-provider-route".into();
    let alternate = Models::from_config(&[changed], Some("chat"), Some("chat"))
        .unwrap()
        .require_evaluation_grants(w.h.db.pool.clone())
        .unwrap();
    let model = alternate.get("chat").unwrap();
    let result = models::with_evaluation_scope(
        w.scope(id, Purpose::Turn).await,
        model.complete("test", "answer", "other-route:0", &mut |_| {}),
    )
    .await;
    assert!(result.is_err());
    assert_eq!(
        w.server.requests().len(),
        1,
        "neither rejected attempt reached upstream"
    );
}

#[tokio::test]
async fn compressor_calls_share_the_thread_allowance() {
    let w = World::new(vec![reply(20_000), reply(100)]).await;
    w.grant(500_000, 50_000, 3600).await;
    let id = w.start().await;
    let models = w.models();
    let model = models.compressor().unwrap();
    let result = models::with_evaluation_scope(
        w.scope(id, Purpose::Compress).await,
        model.complete("Summarize", "long source", "compression:0", &mut |_| {}),
    )
    .await;
    assert!(
        result.is_err(),
        "compression must not bypass a depleted thread allowance"
    );
    assert_eq!(w.server.requests().len(), 1);
}

#[tokio::test]
async fn an_unmeasured_provider_failure_does_not_refund_or_retry() {
    let w = World::new(vec![Reply::error(500, "no usage returned"), reply(100)]).await;
    w.grant(500_000, 50_000, 3600).await;
    w.start().await;
    w.start().await;
    assert_eq!(
        w.server.requests().len(),
        1,
        "unknown usage must retain funding and block retries or later threads"
    );
}

#[tokio::test]
async fn usage_above_the_trusted_call_bound_blocks_further_dispatch() {
    let w = World::new(vec![reply(CALL_BOUND + 1), reply(100)]).await;
    w.grant(500_000, 50_000, 3600).await;
    let id = w.start().await;
    let who = Principal::User {
        id: w.scope(id, Purpose::Turn).await.user,
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    let (events, _) =
        w.h.app
            .threads
            .subscribe(&w.h.app.control, &who, id, 0)
            .await
            .unwrap();
    assert!(
        events.iter().any(|event| event.kind == "turn.failed"),
        "over-bound usage must end in a recorded failure: {events:?}"
    );
    assert!(
        !events.iter().any(|event| event.kind == "assistant.message"),
        "unqualified provider output must not become a committed answer: {events:?}"
    );
    w.start().await;
    assert_eq!(w.server.requests().len(), 1);
}

#[tokio::test]
async fn dropping_a_dispatched_call_keeps_its_hold_after_reconstruction() {
    let w = World::new(vec![reply(100), reply(100).slow(200), reply(100)]).await;
    w.grant(500_000, 50_000, 3600).await;
    let id = w.start().await;
    let scope = w.scope(id, Purpose::Compress).await;
    {
        let models = w.models();
        let model = models.compressor().unwrap();
        let mut ignore = |_: &str| {};
        let request = models::with_evaluation_scope(
            scope,
            model.complete("Summarize", "long source", "abandoned:0", &mut ignore),
        );
        tokio::pin!(request);
        let observed = async {
            tokio::time::timeout(Duration::from_secs(2), async {
                while w.server.requests().len() < 2 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("the owned request reached the scripted provider");
        };
        tokio::select! {
            result = &mut request => panic!("the slow fixture completed before cancellation: {result:?}"),
            () = observed => {}
        }
    }
    let restored = Funding::new(w.h.db.pool.clone());
    let model = w.models().get("chat").unwrap();
    let result = restored
        .reserve(scope, &model.evaluation_binding(), CALL_BOUND)
        .await;
    assert!(
        result.is_err(),
        "reconstruction must preserve the uncertain reservation"
    );
    let result = models::with_evaluation_scope(
        scope,
        model.complete("test", "answer", "after-reconstruction:0", &mut |_| {}),
    )
    .await;
    assert!(result.is_err());
    assert_eq!(w.server.requests().len(), 2);
}

#[tokio::test]
async fn baseline_replica_and_candidate_use_the_same_grant() {
    let w = World::new(vec![reply(100), reply(100), reply(100), reply(100)]).await;
    w.grant(500_000, 50_000, 3600).await;
    let thread = w.start().await;
    let run = w.eval_run(thread, 500_000).await;
    w.advance_evals().await;
    assert_eq!(
        w.server.requests().len(),
        4,
        "one source turn and each of three arms"
    );
    let (status, body) = w
        .call(
            "GET",
            &format!("/api/v1/teams/pilot/evals/security/runs/{run}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["done"], 3, "{body}");
}

#[tokio::test]
async fn the_stored_run_budget_is_checked_before_the_next_arm() {
    let w = World::new(vec![reply(100), reply(15_000), reply(100)]).await;
    w.grant(500_000, 50_000, 3600).await;
    let thread = w.start().await;
    w.eval_run(thread, 32_000).await;
    w.advance_evals().await;
    assert_eq!(
        w.server.requests().len(),
        2,
        "after the first arm consumes 15k, a 32k reservation exceeds this run's remaining 17k"
    );
}

#[tokio::test]
async fn another_member_cannot_read_or_revoke_the_callers_grant() {
    let w = World::new(vec![reply(100)]).await;
    let id = w.grant(500_000, 50_000, 3600).await;
    let (status, grants, _) =
        w.h.call(
            "GET",
            "/api/v1/teams/pilot/evaluation-grants",
            Some(&w.bob),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{grants}");
    assert!(grants.as_array().unwrap().is_empty(), "{grants}");
    let (status, body, _) =
        w.h.call(
            "POST",
            &format!("/api/v1/teams/pilot/evaluation-grants/{id}/revoke"),
            Some(&w.bob),
            Some(json!({})),
        )
        .await;
    assert!(status.is_client_error(), "{status}: {body}");
    w.start().await;
    assert_eq!(
        w.server.requests().len(),
        1,
        "the unrelated caller did not revoke the grant"
    );
}

#[tokio::test]
async fn an_inline_summary_is_funded_on_the_native_turn_path() {
    let w = World::new(vec![reply(100), reply(100), reply(100)]).await;
    w.grant(500_000, 50_000, 3600).await;
    let long = "detailed evidence ".repeat(120);
    let id = w.start_message(&long).await;
    w.send(id).await;
    assert_eq!(
        w.server.requests().len(),
        3,
        "two answers and the inline summary reached the same funded route"
    );
    let (_, calls) = w
        .call("GET", &format!("/api/v1/threads/{id}/model-calls"), None)
        .await;
    assert_eq!(
        calls
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["purpose"] == "compress" && c["outcome"] == "ok")
            .count(),
        1,
        "{calls}"
    );
    let (_, grants) = w
        .call("GET", "/api/v1/teams/pilot/evaluation-grants", None)
        .await;
    assert_eq!(grants[0]["charged_tokens"], 300, "{grants}");
}

#[tokio::test]
async fn a_background_summary_is_funded_on_the_native_compaction_path() {
    let w = World::new(vec![reply(100), reply(100)]).await;
    w.grant(500_000, 50_000, 3600).await;
    let id = w.start_message(&"detailed evidence ".repeat(120)).await;
    assert_eq!(
        w.h.app.threads.compact_idle(id).await.unwrap(),
        hearth_control::threads::CompactionEnd::Done
    );
    assert_eq!(
        w.server.requests().len(),
        2,
        "the summary must have the same grant, not a missing task-local context"
    );
    let (_, grants) = w
        .call("GET", "/api/v1/teams/pilot/evaluation-grants", None)
        .await;
    assert_eq!(grants[0]["charged_tokens"], 200, "{grants}");
}

#[tokio::test]
async fn a_skill_followup_is_charged_with_its_eval_arm() {
    let load =
        Reply::tool("skill-load", "skill", json!({"name": "security-review"})).with_usage(Usage {
            input_tokens: 99,
            output_tokens: 1,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
        });
    let w = World::new(vec![reply(100), reply(100), reply(100), load, reply(100)]).await;
    w.grant(500_000, 50_000, 3600).await;
    let thread = w.start().await;
    let run = w
        .eval_candidate(
            thread,
            500_000,
            json!({"skill": {
                "name": "security-review", "description": "Review source boundaries.",
                "body": "Review the supplied source. Distinguish evidence from assumptions."
            }}),
        )
        .await;
    w.advance_evals().await;
    assert_eq!(
        w.server.requests().len(),
        5,
        "source turn, three arms, and the candidate's skill followup"
    );
    let (_, body) = w
        .call(
            "GET",
            &format!("/api/v1/teams/pilot/evals/security/runs/{run}"),
            None,
        )
        .await;
    assert_eq!(body["done"], 3, "{body}");
    let (_, grants) = w
        .call("GET", "/api/v1/teams/pilot/evaluation-grants", None)
        .await;
    assert_eq!(
        grants[0]["charged_tokens"], 500,
        "both candidate attempts count"
    );
}

#[tokio::test]
async fn revocation_does_not_renew_the_disposable_machines_allowance() {
    let w = World::new(vec![reply(100)]).await;
    let first = w.grant(500_000, 50_000, 3600).await;
    let (status, body) = w
        .call(
            "POST",
            &format!("/api/v1/teams/pilot/evaluation-grants/{first}/revoke"),
            Some(json!({})),
        )
        .await;
    assert!(status.is_success(), "{status}: {body}");
    let (status, body) = w
        .call(
            "POST",
            "/api/v1/teams/pilot/evaluation-grants",
            Some(json!({
                "machine": "audit", "model": "chat", "token_limit": 500000,
                "thread_token_limit": 50000, "lifetime_secs": 3600,
            })),
        )
        .await;
    assert!(
        status.is_client_error(),
        "a second grant would reset the pilot ceiling: {status}: {body}"
    );
    w.start().await;
    assert_eq!(
        w.server.requests().len(),
        0,
        "the revoked allowance stays unavailable"
    );
}

#[tokio::test]
async fn incomplete_or_zero_grant_budgets_are_refused_before_dispatch() {
    let w = World::new(vec![reply(100)]).await;
    for request in [
        json!({"machine":"audit","model":"chat","thread_token_limit":50000,"lifetime_secs":3600}),
        json!({"machine":"audit","model":"chat","token_limit":0,"thread_token_limit":50000,"lifetime_secs":3600}),
        json!({"machine":"audit","model":"chat","token_limit":500000,"thread_token_limit":0,"lifetime_secs":3600}),
    ] {
        let (status, body) = w
            .call(
                "POST",
                "/api/v1/teams/pilot/evaluation-grants",
                Some(request),
            )
            .await;
        assert!(status.is_client_error(), "{status}: {body}");
    }
    w.start().await;
    assert_eq!(w.server.requests().len(), 0);
}

#[tokio::test]
async fn concurrent_calls_cannot_spend_around_an_unsettled_reservation() {
    let w = World::new(vec![
        reply(100),
        reply(100),
        reply(100).slow(100),
        reply(100),
    ])
    .await;
    w.grant(500_000, 50_000, 3600).await;
    let first = w.start().await;
    let second = w.start().await;
    let models = w.models();
    let model = models.get("chat").unwrap();
    let mut ignore_first = |_: &str| {};
    let mut ignore_second = |_: &str| {};
    let (one, two) = tokio::join!(
        models::with_evaluation_scope(
            w.scope(first, Purpose::Compress).await,
            model.complete("Summarize", "one", "concurrent-one:0", &mut ignore_first)
        ),
        models::with_evaluation_scope(
            w.scope(second, Purpose::Compress).await,
            model.complete("Summarize", "two", "concurrent-two:0", &mut ignore_second)
        ),
    );
    assert_eq!(
        usize::from(one.is_ok()) + usize::from(two.is_ok()),
        1,
        "one live reservation serializes the grant; the other attempt is refused: first={one:?}, second={two:?}"
    );
    assert_eq!(
        w.server.requests().len(),
        3,
        "only one concurrent attempt reached upstream"
    );
}

#[tokio::test]
async fn a_reservation_may_use_the_exact_remaining_allowance() {
    let w = World::new(vec![reply(18_000), reply(32_000), reply(100)]).await;
    w.grant(50_000, 50_000, 3600).await;
    let id = w.start().await;
    w.send(id).await;
    w.send(id).await;
    assert_eq!(
        w.server.requests().len(),
        2,
        "the exact 32k remainder admits once, then stops"
    );
    let (_, grants) = w
        .call("GET", "/api/v1/teams/pilot/evaluation-grants", None)
        .await;
    assert_eq!(grants[0]["charged_tokens"], 50_000, "{grants}");
}

#[tokio::test]
async fn evaluation_funding_upgrade_preserves_existing_people_and_migration_receipts() {
    let funding = MIGRATIONS
        .iter()
        .position(|migration| migration.version == 63)
        .expect("evaluation funding migration is registered");
    let previous = &MIGRATIONS[..funding];
    assert_eq!(previous.last().unwrap().version, 62);
    let db = TestDb::with_migrations(previous).await;
    let mut client = db.connect().await;
    let id = Uuid::new_v4();
    client
        .execute(
            "INSERT INTO users(id,oidc_issuer,oidc_subject,email,unix_name,unix_uid)
             VALUES($1,'evaluation-upgrade','retained-pilot','retained@example.test','retainedpilot',31000)",
            &[&id],
        )
        .await
        .unwrap();
    let receipt: String = client
        .query_one("SELECT sha256 FROM schema_migrations WHERE version=62", &[])
        .await
        .unwrap()
        .get(0);
    let later: Vec<i32> = MIGRATIONS[funding..].iter().map(|m| m.version).collect();
    assert_eq!(migrate_with(&mut client, MIGRATIONS).await.unwrap(), later);
    let retained = client
        .query_one(
            "SELECT oidc_subject,email,unix_name,unix_uid,
                    (SELECT sha256 FROM schema_migrations WHERE version=62)
               FROM users WHERE id=$1",
            &[&id],
        )
        .await
        .unwrap();
    assert_eq!(retained.get::<_, String>(0), "retained-pilot");
    assert_eq!(retained.get::<_, String>(1), "retained@example.test");
    assert_eq!(retained.get::<_, String>(2), "retainedpilot");
    assert_eq!(retained.get::<_, i32>(3), 31000);
    assert_eq!(retained.get::<_, String>(4), receipt);
    assert!(
        migrate_with(&mut client, MIGRATIONS)
            .await
            .unwrap()
            .is_empty(),
        "reapplying the registered migrations must not change the upgraded database"
    );
}

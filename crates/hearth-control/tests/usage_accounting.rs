//! Usage must be valid before a provider reply can authorize tools or billing.
//! Real HTTP model transports and PostgreSQL; model responses are scripted.
mod common;

use std::time::Duration;

use common::agent::world;
use hearth_control::models::{ModelConfig, ModelKind, Models};
use hearth_testmodel::{Reply, ScriptedModel, Usage};
use serde_json::json;

fn config(server: &ScriptedModel, kind: ModelKind) -> (ModelConfig, common::TempDir) {
    let keys = common::TempDir::new();
    let key_file = if kind == ModelKind::Anthropic {
        let path = keys.0.join("fake-upstream-key");
        std::fs::write(&path, "test-only-scripted-model-key").unwrap();
        Some(path)
    } else {
        None
    };
    (
        ModelConfig {
            name: "usage-model".into(),
            kind,
            base_url: server.base_url(),
            model: "scripted-usage-model".into(),
            key_file,
            input_usd_per_mtok: 3.0,
            output_usd_per_mtok: 15.0,
            cache_read_usd_per_mtok: 0.3,
            cache_write_usd_per_mtok: 3.75,
            context_window_tokens: None,
            max_output_tokens: 1024,
            timeout_secs: 5,
            prompt_cache: None,
            edit_format: None,
        },
        keys,
    )
}

async fn complete(
    kind: ModelKind,
    usage: Usage,
) -> Result<hearth_control::models::Reply, hearth_control::models::ModelError> {
    let server = ScriptedModel::start(vec![Reply::text("answer").with_usage(usage)])
        .await
        .unwrap();
    let (config, _keys) = config(&server, kind);
    let models = Models::from_config(&[config], None, None).unwrap();
    let result = models
        .get("usage-model")
        .unwrap()
        .complete("system", "question", "usage:1", &mut |_| {})
        .await;
    assert_eq!(
        server.requests().len(),
        1,
        "the model transport must actually observe this usage"
    );
    result
}

fn assert_invalid(
    result: Result<hearth_control::models::Reply, hearth_control::models::ModelError>,
    context: &str,
) {
    assert!(
        result.is_err(),
        "malformed usage was accepted: {context}: {result:?}"
    );
    assert!(
        result.unwrap_err().message.contains("usage"),
        "the error must identify usage, not an unrelated transport failure"
    );
}

#[tokio::test]
async fn valid_cache_counts_keep_protocol_specific_prices_and_totals() {
    let reported = Usage {
        input_tokens: 1500,
        output_tokens: 20,
        cache_read_tokens: 1000,
        cache_write_tokens: 400,
    };
    for (kind, total, cost) in [
        (ModelKind::OpenaiCompatible, 1520, 2400),
        (ModelKind::Anthropic, 2920, 6600),
    ] {
        let reply = complete(kind, reported).await.unwrap();
        assert_eq!(reply.usage.total_tokens, total);
        assert_eq!(reply.usage.cost_micros, Some(cost));
        assert_eq!(
            (
                reply.usage.cache_read_tokens,
                reply.usage.cache_write_tokens
            ),
            (Some(1000), Some(400))
        );
    }
}

#[tokio::test]
async fn a_counter_outside_the_signed_ledger_range_is_rejected() {
    for kind in [ModelKind::OpenaiCompatible, ModelKind::Anthropic] {
        let reported = Usage {
            input_tokens: i64::MAX as u64 + 1,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
        };
        assert_invalid(complete(kind, reported).await, "counter exceeds i64");
    }
}

#[tokio::test]
async fn derived_token_totals_cannot_wrap_or_panic() {
    for (kind, reported) in [
        (
            ModelKind::OpenaiCompatible,
            Usage {
                input_tokens: i64::MAX as u64,
                output_tokens: 1,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
            },
        ),
        (
            ModelKind::Anthropic,
            Usage {
                input_tokens: i64::MAX as u64,
                output_tokens: 0,
                cache_read_tokens: 1,
                cache_write_tokens: 0,
            },
        ),
    ] {
        assert_invalid(complete(kind, reported).await, "derived total exceeds i64");
    }
}

#[tokio::test]
async fn cached_openai_input_cannot_exceed_the_reported_total_input() {
    for (read, write) in [(2, 0), (1, 1), (i64::MAX as u64, i64::MAX as u64)] {
        let reported = Usage {
            input_tokens: 1,
            output_tokens: 0,
            cache_read_tokens: read,
            cache_write_tokens: write,
        };
        assert_invalid(
            complete(ModelKind::OpenaiCompatible, reported).await,
            "contradictory cache classes",
        );
    }
}

#[tokio::test]
async fn a_price_product_outside_the_ledger_range_is_not_a_saturated_bill() {
    let reported = Usage {
        input_tokens: i64::MAX as u64 / 2,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
    };
    assert_invalid(
        complete(ModelKind::OpenaiCompatible, reported).await,
        "price product overflow",
    );
}

#[tokio::test]
async fn invalid_operator_prices_are_rejected_during_configuration() {
    let server = ScriptedModel::start(vec![]).await.unwrap();
    for value in [-1.0, f64::NAN, f64::INFINITY, 1_000_000_001.0] {
        for field in 0..4 {
            let (mut config, _keys) = config(&server, ModelKind::OpenaiCompatible);
            match field {
                0 => config.input_usd_per_mtok = value,
                1 => config.output_usd_per_mtok = value,
                2 => config.cache_read_usd_per_mtok = value,
                _ => config.cache_write_usd_per_mtok = value,
            }
            assert!(
                Models::from_config(&[config], None, None).is_err(),
                "invalid model price accepted: field={field}, value={value}"
            );
        }
    }
    assert!(
        server.requests().is_empty(),
        "configuration validation must not call a model"
    );
}

#[tokio::test]
async fn malformed_usage_cannot_admit_a_tool_or_fabricate_a_ledger_charge() {
    let reported = Usage {
        input_tokens: 1,
        output_tokens: 0,
        cache_read_tokens: 2,
        cache_write_tokens: 0,
    };
    let w = world(
        vec![
            Reply::tool(
                "invalid-usage-tool",
                "bash",
                json!({"command":"printf forbidden > invalid-usage-marker"}),
            )
            .with_usage(reported),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("do the work", json!({"mode":"auto"})).await;
    w.settled(&id).await;
    assert!(
        !w.sshd.work().join("invalid-usage-marker").exists(),
        "malformed usage ran a bash tool before validation"
    );
    let events = w.events(&id).await;
    assert!(
        events.iter().any(|(kind, payload)| kind == "turn.failed"
            && payload["error"]
                .as_str()
                .is_some_and(|s| s.contains("usage"))),
        "the rejected usage needs a durable error: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|(kind, _)| kind == "assistant.message" || kind == "tool.started"),
        "a rejected provider reply entered the execution journal"
    );
    assert!(
        w.calls(&id).await.is_empty(),
        "a rejected provider reply proposed a tool call"
    );
    let (status, calls) = w
        .call(
            &w.alice,
            "GET",
            &format!("/api/v1/threads/{id}/model-calls"),
            None,
        )
        .await;
    assert!(status.is_success(), "{calls}");
    let calls = calls.as_array().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["outcome"], "error");
    for field in ["input_tokens", "output_tokens", "cost_micros"] {
        assert!(
            calls[0][field].is_null(),
            "unknown {field} was fabricated: {:?}",
            calls[0]
        );
    }
    assert_eq!(
        w.chat.requests().len(),
        1,
        "invalid usage must not silently retry the model"
    );
}

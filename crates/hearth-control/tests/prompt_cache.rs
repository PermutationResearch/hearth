//! Prompt caching on OpenAI-compatible routes (Threads plan T-D15): Claude
//! models (OpenRouter's `anthropic/…`) get Anthropic's cache markers, other
//! models get plain requests, and the ledger's usage counts what the
//! provider wrote to the cache.

use hearth_control::models::{ModelConfig, ModelKind, Models};
use hearth_testmodel::{Reply, ScriptedModel, Usage};
use serde_json::{Value, json};

fn config(name: &str, model: &str, server: &ScriptedModel, cache: Option<bool>) -> ModelConfig {
    ModelConfig {
        name: name.into(),
        kind: ModelKind::OpenaiCompatible,
        base_url: server.base_url(),
        model: model.into(),
        key_file: None,
        input_usd_per_mtok: 3.0,
        output_usd_per_mtok: 15.0,
        cache_read_usd_per_mtok: 0.3,
        cache_write_usd_per_mtok: 3.75,
        context_window_tokens: None,
        max_output_tokens: 1024,
        timeout_secs: 10,
        prompt_cache: cache,
        edit_format: None,
    }
}

#[tokio::test]
async fn claude_models_mark_the_prompt_for_the_cache() {
    let server = ScriptedModel::start(vec![Reply::text("a"), Reply::text("b"), Reply::text("c")])
        .await
        .unwrap();
    let models = Models::from_config(
        &[
            config("claude", "anthropic/claude-sonnet-5.5", &server, None),
            config("qwen", "qwen/qwen3-coder", &server, None),
            config("off", "anthropic/claude-sonnet-5.5", &server, Some(false)),
        ],
        None,
        None,
    )
    .unwrap();
    for (i, name) in ["claude", "qwen", "off"].iter().enumerate() {
        models
            .get(name)
            .unwrap()
            .complete(
                "stable system",
                "hello",
                &format!("cache-{i}:1"),
                &mut |_| {},
            )
            .await
            .unwrap();
    }
    let bodies: Vec<Value> = server.requests().into_iter().map(|r| r.body).collect();
    assert_eq!(
        bodies[0]["messages"][0]["content"],
        json!([{"type": "text", "text": "stable system", "cache_control": {"type": "ephemeral"}}]),
        "the system prompt (and the tools before it) is a breakpoint"
    );
    assert_eq!(
        bodies[0]["cache_control"],
        json!({"type": "ephemeral"}),
        "the top-level marker follows the conversation's tail"
    );
    assert_eq!(bodies[0]["messages"][1]["content"], "hello");
    for (body, why) in [
        (&bodies[1], "not a Claude model"),
        (&bodies[2], "turned off"),
    ] {
        assert_eq!(body["messages"][0]["content"], "stable system", "{why}");
        assert!(body.get("cache_control").is_none(), "{why}: {body}");
    }
}

#[tokio::test]
async fn cache_writes_are_counted_and_priced() {
    let server = ScriptedModel::start(vec![Reply::text("ok").with_usage(Usage {
        input_tokens: 1500,
        output_tokens: 20,
        cache_read_tokens: 1000,
        cache_write_tokens: 400,
    })])
    .await
    .unwrap();
    let models = Models::from_config(
        &[config(
            "claude",
            "anthropic/claude-sonnet-5.5",
            &server,
            None,
        )],
        None,
        None,
    )
    .unwrap();
    let reply = models
        .get("claude")
        .unwrap()
        .complete("s", "u", "writes:1", &mut |_| {})
        .await
        .unwrap();
    let usage = reply.usage;
    assert_eq!(
        (usage.cache_read_tokens, usage.cache_write_tokens),
        (Some(1000), Some(400)),
        "OpenRouter reports writes in prompt_tokens_details"
    );
    assert_eq!(
        usage.total_tokens, 1520,
        "cached input still counts toward a budget"
    );
    // 100 uncached × $3 + 20 × $15 + 1000 read × $0.30 + 400 written × $3.75,
    // per million tokens.
    assert_eq!(usage.cost_micros, Some(2400));
}

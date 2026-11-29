//! Model access for the built-in agent: configured in the control plane,
//! keys read from files the control plane alone can read, never sent to a
//! machine (DESIGN D8, Threads plan T-D8). API keys or self-hosted models
//! only; no subscription logins.
//!
//! ```toml
//! default_model = "sonnet"        # optional: the first model otherwise
//! compressor_model = "haiku"      # optional: the default model otherwise
//!
//! [[models]]
//! name = "sonnet"
//! kind = "anthropic"              # or "openai-compatible", "openai-responses"
//! base_url = "https://api.anthropic.com/v1"
//! model = "claude-sonnet-4-5"
//! key_file = "/etc/hearth/anthropic-key"   # omit for a keyless self-hosted model
//! input_usd_per_mtok = 3.0
//! output_usd_per_mtok = 15.0
//! cache_read_usd_per_mtok = 0.3
//! cache_write_usd_per_mtok = 3.75
//! # prompt_cache = false          # on for Anthropic and for Claude models on
//!                                 # OpenAI-compatible routes (OpenRouter)
//! ```

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use hearth_agent_core::{AgentEventKind, EventSink};
use hearth_agent_provider_http::{
    AnthropicConfig, AnthropicModel, HttpModel, OpenAiCompatibleConfig, OpenAiCompatibleModel,
    OpenAiResponsesConfig, OpenAiResponsesModel,
};
use hearth_agent_transport::tower::Service;
use hearth_agent_transport::{
    ChatMessage, ChatRole, ProviderAttempt, RecoveryCapability, ToolChoice, TraceContext,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tracing::Instrument;

use crate::{Error, Result};

tokio::task_local! {
    /// Server-derived attribution for one funded model operation.
    static EVALUATION_SCOPE: crate::evaluation_funding::Scope;
}

/// Attribute every model operation in `future` to its evaluation grant scope.
/// Spawned tasks do not inherit this scope and must receive their own explicitly.
pub async fn with_evaluation_scope<F: Future>(
    scope: crate::evaluation_funding::Scope,
    future: F,
) -> F::Output {
    EVALUATION_SCOPE.scope(scope, future).await
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ModelConfig {
    /// What threads and the config call it.
    pub name: String,
    pub kind: ModelKind,
    /// Up to the API version, e.g. `https://api.anthropic.com/v1`.
    pub base_url: String,
    /// The provider's model id.
    pub model: String,
    /// A file holding the API key (mode 0600). None for a keyless server.
    #[serde(default)]
    pub key_file: Option<PathBuf>,
    #[serde(default)]
    pub input_usd_per_mtok: f64,
    #[serde(default)]
    pub output_usd_per_mtok: f64,
    #[serde(default)]
    pub cache_read_usd_per_mtok: f64,
    #[serde(default)]
    pub cache_write_usd_per_mtok: f64,
    /// Authoritative operator-configured context capacity; absent means unknown.
    /// Native gateway funding additionally trusts this as the pinned upstream's
    /// upper bound on total billable input, output and cache tokens. It reserves
    /// the full capacity at the highest configured token price; a tokenizer
    /// estimate or local output default cannot establish this contract. Missing
    /// capacity refuses native admission. Unknown non-token fees stay unqualified.
    #[serde(default)]
    pub context_window_tokens: Option<u64>,
    /// Anthropic needs a cap on output tokens per call.
    #[serde(default = "default_max_output_tokens")]
    pub max_output_tokens: u32,
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    /// Mark the prompt for Anthropic's cache (T-D15). Unset: on for the
    /// `anthropic` kind and for Claude models on OpenAI-compatible routes,
    /// off otherwise.
    #[serde(default)]
    pub prompt_cache: Option<bool>,
}

impl ModelConfig {
    fn valid_prices(&self) -> bool {
        [
            self.input_usd_per_mtok,
            self.output_usd_per_mtok,
            self.cache_read_usd_per_mtok,
            self.cache_write_usd_per_mtok,
        ]
        .into_iter()
        .all(|price| price.is_finite() && (0.0..=1e9).contains(&price))
    }

    /// Whether requests carry cache breakpoints.
    pub fn caches_prompt(&self) -> bool {
        self.prompt_cache.unwrap_or(match self.kind {
            ModelKind::Anthropic => true,
            ModelKind::OpenaiCompatible => {
                let model = self.model.to_ascii_lowercase();
                model.starts_with("anthropic/") || model.contains("claude")
            }
            ModelKind::OpenaiResponses => false,
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ModelKind {
    Anthropic,
    OpenaiCompatible,
    OpenaiResponses,
}

fn default_max_output_tokens() -> u32 {
    8192
}

fn default_timeout_secs() -> u64 {
    300
}

/// A provider that accepts the request and then sends nothing is not
/// distinguished from a slow one by `timeout_secs`, which bounds the whole
/// request. These two budgets bound the *gap*: dispatch to the first stream
/// event, then event to event. A reply that legitimately takes longer than
/// the request timeout is still cut by that timeout, not here.
const FIRST_EVENT_TIMEOUT: Duration = Duration::from_secs(60);
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);

/// Token usage of one call as the provider reported it, plus what Hearth
/// derives from it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cache_read_tokens: Option<i64>,
    pub cache_write_tokens: Option<i64>,
    /// Every input token (cached or not) plus every output token: what a
    /// thread's budget counts.
    pub total_tokens: i64,
    pub cost_micros: Option<i64>,
}

/// Ask the server for its window ([`Model::served_window`]).
async fn probe_window(config: &ModelConfig) -> Served {
    let base = config.base_url.trim_end_matches('/');
    let origin = base.strip_suffix("/v1").unwrap_or(base);
    let Ok(client) = reqwest::Client::builder()
        .timeout(WINDOW_PROBE_TIMEOUT)
        .build()
    else {
        return Served::CannotSay;
    };
    let get = |path: &str| {
        let request = client.get(format!("{origin}{path}"));
        async move {
            let response = request.send().await.ok()?;
            if !response.status().is_success() {
                return None;
            }
            response.json::<serde_json::Value>().await.ok()
        }
    };
    // llama.cpp: the context each slot serves.
    if let Some(n) = get("/props")
        .await
        .and_then(|props| props["default_generation_settings"]["n_ctx"].as_u64())
    {
        return Served::Known(n);
    }
    // Ollama: the loaded model's context; none until it is loaded.
    let Some(ps) = get("/api/ps").await else {
        return Served::CannotSay;
    };
    ps["models"]
        .as_array()
        .and_then(|models| {
            models.iter().find_map(|m| {
                (m["name"] == config.model.as_str() || m["model"] == config.model.as_str())
                    .then(|| m["context_length"].as_u64())
                    .flatten()
            })
        })
        .map_or(Served::NotYet, Served::Known)
}

/// Why a model call failed: words a person can read, and whether trying
/// again is safe and might help.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelError {
    pub message: String,
    /// The request never reached the provider, or the provider refused it
    /// for a reason that can pass (a rate limit, an overload, an empty
    /// reply). Nothing it returned was used, so asking again is safe. A
    /// request that may have been accepted is never retried.
    pub retryable: bool,
    /// How long the provider asked to wait (`Retry-After`).
    pub server_delay: Option<Duration>,
    /// Whether dispatch was accepted or its outcome is still uncertain.
    pub boundary: hearth_agent_transport::BoundaryOutcome,
    /// Measurements received with a reply whose text cannot be used. Boxed so
    /// that `Result<_, ModelError>` stays small (clippy `result_large_err`).
    pub usage: Option<Box<Usage>>,
}

impl ModelError {
    fn of(error: hearth_agent_transport::TransportError) -> Self {
        // The transport's own rule for a call that cannot reconcile: never
        // sent, or refused for a passing reason; never an ambiguous one.
        let policy =
            hearth_agent_transport::ProviderRetryPolicy::new(RecoveryCapability::ReconcileOnly);
        Self {
            retryable: policy.may_retry(error.boundary),
            server_delay: error.server_delay,
            message: error.message,
            boundary: error.boundary,
            usage: None,
        }
    }

    fn fatal(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: false,
            server_delay: None,
            boundary: hearth_agent_transport::BoundaryOutcome::Ambiguous,
            usage: None,
        }
    }
}

impl std::fmt::Display for ModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// What a completed call returned.
#[derive(Clone, Debug)]
pub struct Reply {
    pub text: String,
    /// Tools the model asked to call, in order.
    pub tool_calls: Vec<hearth_agent_transport::ProviderToolCall>,
    pub usage: Usage,
    pub truncated: bool,
    /// The provider ended the reply early for another reason: interrupted
    /// (nothing in it may be used) or filtered (the text is partial).
    pub stop: Option<hearth_agent_transport::OutputStop>,
    /// Private provider continuation state (OpenAI Responses reasoning items,
    /// Anthropic signed thinking). Opaque, never shown to a person; replayed
    /// to the provider for the rest of the run (A23).
    pub reasoning: Vec<hearth_agent_transport::ReasoningItem>,
    /// Time from dispatch to the first streamed text delta, when text ever
    /// streamed. A reply that produced only tool calls or ended early has
    /// none. Recorded so a team can separate prefill from decode.
    pub first_delta_ms: Option<u64>,
}

pub struct Model {
    pub config: ModelConfig,
    client: HttpModel,
    /// The window the server last said it serves, and when it was asked.
    served: tokio::sync::Mutex<Option<(std::time::Instant, Served)>>,
    /// Present only on an isolated evaluation-only registry.
    evaluation_funding: Option<Arc<crate::evaluation_funding::Funding>>,
}

/// How often a server is asked for the window it serves.
const WINDOW_PROBE_EVERY: Duration = Duration::from_secs(60);
/// How long a server that cannot say is believed.
const WINDOW_UNKNOWABLE_FOR: Duration = Duration::from_secs(600);

/// What a server says about the window it serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Served {
    Known(u64),
    /// It can say, but not yet: Ollama reports a model's window once the
    /// model is loaded, so it is asked again at the next call.
    NotYet,
    /// It has no way to say (neither llama.cpp nor Ollama).
    CannotSay,
}
const WINDOW_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// The context window a call can count on, and where that number came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    pub tokens: u64,
    pub source: String,
}

impl Model {
    /// Build a comparison-only client using a token owned by the thread starter.
    pub(crate) fn for_chatgpt_plan(&self, token: String) -> Result<Self> {
        if self.config.kind != ModelKind::OpenaiResponses
            || self.config.base_url.trim_end_matches('/') != "https://api.openai.com/v1"
            || self.config.key_file.is_some()
        {
            return Err(Error::Denied("invalid ChatGPT plan model route".into()));
        }
        let config = self.config.clone();
        let client = OpenAiResponsesModel::new(
            OpenAiResponsesConfig::new(
                config.base_url.clone(),
                config.model.clone(),
                Duration::from_secs(config.timeout_secs),
            )
            .with_api_key(Some(token))
            .with_chatgpt_plan(),
        )
        .map_err(|_| Error::Invalid("ChatGPT plan model could not be initialized".into()))?;
        Ok(Self {
            config,
            client: HttpModel::OpenAiResponses(client),
            served: tokio::sync::Mutex::new(None),
            evaluation_funding: None,
        })
    }

    fn build(config: ModelConfig) -> Result<Self> {
        Self::build_with_output_limit(config, None)
    }

    fn build_with_output_limit(config: ModelConfig, output_limit: Option<u32>) -> Result<Self> {
        if output_limit == Some(0) {
            return Err(Error::Invalid(
                "evaluation-only model max_output_tokens must be positive".into(),
            ));
        }
        if config
            .context_window_tokens
            .is_some_and(|v| v == 0 || v > 1_000_000_000)
        {
            return Err(Error::Invalid(
                "context_window_tokens must be 1–1,000,000,000 or omitted".into(),
            ));
        }
        if !config.valid_prices() {
            return Err(Error::Invalid(format!(
                "model {}: token prices must be finite and within 0..=1,000,000,000 USD per million tokens",
                config.name
            )));
        }
        let key = match &config.key_file {
            Some(path) => Some(
                std::fs::read_to_string(path)
                    .map_err(|e| {
                        Error::Invalid(format!(
                            "model {}: cannot read key file {}: {e}",
                            config.name,
                            path.display()
                        ))
                    })?
                    .trim()
                    .to_owned(),
            ),
            None => None,
        };
        let timeout = Duration::from_secs(config.timeout_secs);
        let invalid = |e: hearth_agent_transport::TransportError| {
            Error::Invalid(format!("model {}: {e:?}", config.name))
        };
        let client = match config.kind {
            ModelKind::Anthropic => {
                let key = key.ok_or_else(|| {
                    Error::Invalid(format!("model {}: anthropic needs a key_file", config.name))
                })?;
                let mut anthropic = AnthropicConfig::new(
                    config.base_url.clone(),
                    key,
                    config.model.clone(),
                    timeout,
                );
                anthropic.max_output_tokens = config.max_output_tokens;
                let anthropic = anthropic.with_prompt_cache(config.caches_prompt());
                HttpModel::Anthropic(AnthropicModel::new(anthropic).map_err(invalid)?)
            }
            ModelKind::OpenaiCompatible => {
                let mut openai = OpenAiCompatibleConfig::new(
                    config.base_url.clone(),
                    config.model.clone(),
                    timeout,
                )
                .with_api_key(key)
                .with_prompt_cache(config.caches_prompt());
                if let Some(tokens) = output_limit {
                    openai = openai.with_max_output_tokens(tokens);
                }
                HttpModel::OpenAiCompatible(OpenAiCompatibleModel::new(openai).map_err(invalid)?)
            }
            ModelKind::OpenaiResponses => {
                let mut responses = OpenAiResponsesConfig::new(
                    config.base_url.clone(),
                    config.model.clone(),
                    timeout,
                )
                .with_api_key(key);
                if let Some(tokens) = output_limit {
                    responses = responses.with_max_output_tokens(tokens);
                }
                HttpModel::OpenAiResponses(OpenAiResponsesModel::new(responses).map_err(invalid)?)
            }
        };
        Ok(Self {
            config,
            client,
            served: tokio::sync::Mutex::new(None),
            evaluation_funding: None,
        })
    }

    /// Immutable route, capacity and credential-source identity for token grants.
    /// The digest contains no provider key material.
    pub fn evaluation_binding(&self) -> String {
        let config = &self.config;
        let encoded = serde_json::json!({
            "version": 1,
            "name": config.name,
            "kind": provider_name(config.kind),
            "base_url": config.base_url,
            "model": config.model,
            "context_window_tokens": config.context_window_tokens,
            "max_output_tokens": config.max_output_tokens,
            "timeout_secs": config.timeout_secs,
            "prompt_cache": config.caches_prompt(),
            "key_file": config.key_file,
            "input_price_bits": config.input_usd_per_mtok.to_bits(),
            "output_price_bits": config.output_usd_per_mtok.to_bits(),
            "cache_read_price_bits": config.cache_read_usd_per_mtok.to_bits(),
            "cache_write_price_bits": config.cache_write_usd_per_mtok.to_bits(),
        });
        format!(
            "sha256:{:x}",
            Sha256::digest(encoded.to_string().as_bytes())
        )
    }

    /// The smallest of the configured `context_window_tokens` and the window
    /// the server says it serves ([`Model::served_window`]); `None` when
    /// neither is known.
    pub async fn window(&self) -> Option<Window> {
        let configured = self.config.context_window_tokens.map(|tokens| Window {
            tokens,
            source: "context_window_tokens in the configuration".into(),
        });
        let served = self.served_window().await.map(|tokens| Window {
            tokens,
            source: "what the model server reports".into(),
        });
        match (configured, served) {
            (Some(c), Some(s)) => Some(if s.tokens < c.tokens { s } else { c }),
            (c, s) => c.or(s),
        }
    }

    /// The window a self-hosted OpenAI-compatible server serves, when it
    /// says: llama.cpp's `/props` (`n_ctx`) or Ollama's `/api/ps` (the
    /// loaded model's `context_length`; unknown until it is loaded). A
    /// server may serve less than the model supports (Ollama defaults to
    /// 4,096 tokens) and cut a longer prompt silently. A known window is
    /// believed for a minute; a server that cannot say, for ten; an Ollama
    /// whose model is not loaded yet is asked again at the next call. Other
    /// kinds are never asked.
    pub async fn served_window(&self) -> Option<u64> {
        if self.config.kind != ModelKind::OpenaiCompatible {
            return None;
        }
        let mut served = self.served.lock().await;
        let fresh = |at: std::time::Instant, said: Served| match said {
            Served::Known(_) => at.elapsed() < WINDOW_PROBE_EVERY,
            Served::CannotSay => at.elapsed() < WINDOW_UNKNOWABLE_FOR,
            Served::NotYet => false,
        };
        let said = match *served {
            Some((at, said)) if fresh(at, said) => said,
            _ => {
                let said = probe_window(&self.config).await;
                *served = Some((std::time::Instant::now(), said));
                said
            }
        };
        match said {
            Served::Known(tokens) => Some(tokens),
            Served::NotYet | Served::CannotSay => None,
        }
    }

    /// One model call: `system`, then `user`, streaming the reply's text to
    /// `on_delta` as it arrives. A call is never retried here: the caller
    /// records each attempt in the ledger. A reply the provider interrupted
    /// or filtered is an error: its text is not a whole answer, but its
    /// measured usage and re-dispatch boundary remain available to accounting.
    pub async fn complete(
        &self,
        system: &str,
        user: &str,
        idempotency_key: &str,
        on_delta: &mut (dyn FnMut(&str) + Send),
    ) -> std::result::Result<Reply, ModelError> {
        let reply = self
            .converse(
                vec![
                    ChatMessage::text(ChatRole::System, system),
                    ChatMessage::text(ChatRole::User, user),
                ],
                Vec::new(),
                idempotency_key,
                on_delta,
            )
            .await?;
        let message = match &reply.stop {
            Some(hearth_agent_transport::OutputStop::Interrupted(reason)) => {
                format!("the provider interrupted the reply ({reason})")
            }
            Some(hearth_agent_transport::OutputStop::Filtered) => {
                "the provider's content filter withheld part of the reply".into()
            }
            None => return Ok(reply),
        };
        Err(ModelError {
            usage: Some(Box::new(reply.usage)),
            ..ModelError::fatal(message)
        })
    }

    /// One model call over a whole conversation, with tools on offer. Its
    /// span (`chat <model>`) records the tokens, the time to the first text
    /// and how the reply ended.
    pub async fn converse(
        &self,
        messages: Vec<ChatMessage>,
        tools: Vec<hearth_agent_tools::ToolDefinition>,
        idempotency_key: &str,
        on_delta: &mut (dyn FnMut(&str) + Send),
    ) -> std::result::Result<Reply, ModelError> {
        let reservation = if let Some(funding) = &self.evaluation_funding {
            let scope = EVALUATION_SCOPE.try_with(|scope| *scope).map_err(|_| {
                evaluation_admission_error("evaluation-only model call has no grant scope")
            })?;
            let bound = self.config.context_window_tokens.ok_or_else(|| {
                evaluation_admission_error(
                    "evaluation-only model needs an operator-pinned total token upper bound",
                )
            })?;
            Some(
                funding
                    .reserve(scope, &self.evaluation_binding(), bound)
                    .await
                    .map_err(|error| evaluation_admission_error(error.to_string()))?,
            )
        } else {
            None
        };
        let span = tracing::info_span!(
            "gen_ai.chat",
            otel.name = %format!("chat {}", self.config.model),
            otel.kind = "client",
            otel.status_code = tracing::field::Empty,
            otel.status_description = tracing::field::Empty,
            gen_ai.operation.name = "chat",
            gen_ai.provider.name = provider_name(self.config.kind),
            gen_ai.request.model = %self.config.model,
            gen_ai.request.max_tokens = self.config.max_output_tokens,
            hearth.model = %self.config.name,
            hearth.gen_ai.messages = messages.len(),
            hearth.gen_ai.tools = tools.len(),
            gen_ai.usage.input_tokens = tracing::field::Empty,
            gen_ai.usage.output_tokens = tracing::field::Empty,
            gen_ai.usage.cache_read.input_tokens = tracing::field::Empty,
            gen_ai.usage.cache_creation.input_tokens = tracing::field::Empty,
            hearth.gen_ai.cost_micros = tracing::field::Empty,
            hearth.gen_ai.tool_calls = tracing::field::Empty,
            hearth.gen_ai.first_delta_ms = tracing::field::Empty,
            error.type = tracing::field::Empty,
        );
        let started = std::time::Instant::now();
        let mut first_delta = None;
        let mut timed = |delta: &str| {
            first_delta.get_or_insert_with(|| started.elapsed());
            on_delta(delta);
        };
        let mut result = self
            .call(messages, tools, idempotency_key, &mut timed)
            .instrument(span.clone())
            .await;
        if let (Some(funding), Some(reservation)) = (&self.evaluation_funding, reservation) {
            let usage = match &result {
                Ok(reply) => Some(reply.usage),
                Err(error) => error.usage.as_deref().copied(),
            };
            let measured = usage
                .as_ref()
                .filter(|usage| usage.input_tokens.is_some() && usage.output_tokens.is_some());
            if let Err(error) = funding.settle(reservation, measured).await {
                let cause = match &result {
                    Err(cause) => format!("; model call failed: {}", cause.message),
                    Ok(_) => String::new(),
                };
                result = Err(ModelError {
                    message: format!("evaluation token settlement failed: {error}{cause}"),
                    retryable: false,
                    server_delay: None,
                    boundary: hearth_agent_transport::BoundaryOutcome::Ambiguous,
                    usage: usage.map(Box::new),
                });
            }
        }
        if let Some(first) = first_delta {
            span.record("hearth.gen_ai.first_delta_ms", first.as_millis() as u64);
        }
        let result = result.map(|mut reply| {
            reply.first_delta_ms = first_delta.map(|first| first.as_millis() as u64);
            reply
        });
        match &result {
            Ok(reply) => record_reply(&span, reply),
            Err(error) => {
                span.record(
                    "error.type",
                    if error.retryable {
                        "retryable"
                    } else {
                        "model_error"
                    },
                );
                span.record("otel.status_code", "ERROR");
                span.record(
                    "otel.status_description",
                    crate::tools::cut(&error.message, 300).as_str(),
                );
            }
        }
        result
    }

    async fn call(
        &self,
        messages: Vec<ChatMessage>,
        tools: Vec<hearth_agent_tools::ToolDefinition>,
        idempotency_key: &str,
        on_delta: &mut (dyn FnMut(&str) + Send),
    ) -> std::result::Result<Reply, ModelError> {
        let (events, mut stream) = EventSink::channel(idempotency_key.to_owned());
        let attempt = ProviderAttempt {
            messages,
            tools,
            detached_call_ids: Vec::new(),
            tool_choice: ToolChoice::Auto,
            recovery_capability: RecoveryCapability::ReconcileOnly,
            idempotency_key: idempotency_key.to_owned(),
            attempt: 1,
            max_attempts: 1,
            events,
            trace: TraceContext::none(),
        };
        let mut client = self.client.clone();
        let call = client.call(attempt);
        tokio::pin!(call);
        let first_budget = FIRST_EVENT_TIMEOUT;
        let idle_budget = IDLE_TIMEOUT;
        let mut deltas_open = true;
        let mut first_event = true;
        let mut delivered = false;
        let result = loop {
            if !deltas_open {
                break (&mut call).await;
            }
            let budget = if first_event { first_budget } else { idle_budget };
            let deadline = tokio::time::sleep(budget);
            tokio::pin!(deadline);
            tokio::select! {
                result = &mut call => break result,
                event = stream.recv() => match event {
                    Some(event) => {
                        first_event = false;
                        delivered |= deliver(&event, on_delta);
                    }
                    None => deltas_open = false,
                },
                () = &mut deadline, if !budget.is_zero() => {
                    return Err(ModelError {
                        message: format!(
                            "the provider sent no {} within {}s; the request may have been accepted, so it was not retried",
                            if first_event { "first event" } else if delivered { "further output" } else { "stream activity" },
                            budget.as_secs()
                        ),
                        retryable: false,
                        server_delay: None,
                        boundary: hearth_agent_transport::BoundaryOutcome::Ambiguous,
                        usage: None,
                    });
                }
            }
        };
        // The call's sink is gone with it; whatever it buffered still counts.
        while let Some(event) = stream.recv().await {
            deliver(&event, on_delta);
        }
        let response = result.map_err(ModelError::of)?;
        Ok(Reply {
            text: response.message,
            tool_calls: response.tool_calls,
            usage: self
                .usage(response.provider_usage.as_ref())
                .map_err(ModelError::fatal)?,
            truncated: response.output_truncated,
            stop: response.output_stop,
            reasoning: response.reasoning,
            first_delta_ms: None,
        })
    }

    /// Provider usage normalized for budgets and priced. Anthropic reports
    /// cached input apart from `input_tokens`; OpenAI includes it. Reject
    /// unrepresentable/contradictory usage before the reply can admit tools;
    /// missing reports stay unknown rather than becoming a fabricated charge.
    pub fn usage(
        &self,
        reported: Option<&hearth_agent_transport::ProviderUsage>,
    ) -> std::result::Result<Usage, String> {
        let Some(reported) = reported else {
            return Ok(Usage::default());
        };
        let range_error = || "model usage exceeds the signed accounting range".to_owned();
        let n = |v: Option<u64>| -> std::result::Result<Option<i64>, String> {
            v.map(i64::try_from).transpose().map_err(|_| range_error())
        };
        let (input, output, read, write) = (
            n(reported.input_tokens)?,
            n(reported.output_tokens)?,
            n(reported.cached_input_tokens)?,
            n(reported.cache_creation_input_tokens)?,
        );
        let cached = read
            .unwrap_or(0)
            .checked_add(write.unwrap_or(0))
            .ok_or_else(range_error)?;
        let (uncached, all_input) = match self.config.kind {
            ModelKind::Anthropic => {
                let uncached = input.unwrap_or(0);
                (
                    uncached,
                    uncached.checked_add(cached).ok_or_else(range_error)?,
                )
            }
            ModelKind::OpenaiCompatible | ModelKind::OpenaiResponses => {
                let all = input.unwrap_or(0);
                let uncached = if input.is_some() {
                    all.checked_sub(cached)
                        .filter(|value| *value >= 0)
                        .ok_or_else(|| "model usage cached input exceeds total input".to_owned())?
                } else {
                    0
                };
                (uncached, all)
            }
        };
        let total_tokens = all_input
            .checked_add(output.unwrap_or(0))
            .ok_or_else(range_error)?;
        let c = &self.config;
        if !c.valid_prices() {
            return Err("model usage has invalid token prices".into());
        }
        let priced = c.input_usd_per_mtok > 0.0
            || c.output_usd_per_mtok > 0.0
            || c.cache_read_usd_per_mtok > 0.0
            || c.cache_write_usd_per_mtok > 0.0;
        let cost_micros = if input.is_some() && output.is_some() && priced {
            // USD per million tokens times tokens equals microdollars.
            let cost = (uncached as f64 * c.input_usd_per_mtok
                + output.unwrap_or(0) as f64 * c.output_usd_per_mtok
                + read.unwrap_or(0) as f64 * c.cache_read_usd_per_mtok
                + write.unwrap_or(0) as f64 * c.cache_write_usd_per_mtok)
                .round();
            if !cost.is_finite() || !(0.0..i64::MAX as f64).contains(&cost) {
                return Err("model usage cost exceeds the signed accounting range".into());
            }
            Some(cost as i64)
        } else {
            None
        };
        Ok(Usage {
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: read,
            cache_write_tokens: write,
            total_tokens,
            cost_micros,
        })
    }
}

fn evaluation_admission_error(message: impl Into<String>) -> ModelError {
    ModelError {
        message: message.into(),
        retryable: false,
        server_delay: None,
        boundary: hearth_agent_transport::BoundaryOutcome::NotDispatched,
        usage: None,
    }
}

/// The provider as OpenTelemetry's GenAI conventions name it.
fn provider_name(kind: ModelKind) -> &'static str {
    match kind {
        ModelKind::Anthropic => "anthropic",
        ModelKind::OpenaiResponses => "openai",
        // A self-hosted server speaking OpenAI's chat API: not OpenAI.
        ModelKind::OpenaiCompatible => "openai_compatible",
    }
}

/// A finished call's tokens and ending, on its span. Input counts every
/// input token, cached or not, as the conventions ask.
fn record_reply(span: &tracing::Span, reply: &Reply) {
    let usage = &reply.usage;
    if usage.input_tokens.is_some() {
        let input = usage.total_tokens - usage.output_tokens.unwrap_or(0);
        span.record("gen_ai.usage.input_tokens", input);
    }
    if let Some(output) = usage.output_tokens {
        span.record("gen_ai.usage.output_tokens", output);
    }
    if let Some(read) = usage.cache_read_tokens {
        span.record("gen_ai.usage.cache_read.input_tokens", read);
    }
    if let Some(write) = usage.cache_write_tokens {
        span.record("gen_ai.usage.cache_creation.input_tokens", write);
    }
    if let Some(cost) = usage.cost_micros {
        span.record("hearth.gen_ai.cost_micros", cost);
    }
    span.record("hearth.gen_ai.tool_calls", reply.tool_calls.len());
    let ending = match &reply.stop {
        Some(hearth_agent_transport::OutputStop::Interrupted(_)) => "interrupted",
        Some(hearth_agent_transport::OutputStop::Filtered) => "content_filter",
        None if reply.truncated => "length",
        None if !reply.tool_calls.is_empty() => "tool_calls",
        None => "stop",
    };
    crate::otel::record_strings(span, "gen_ai.response.finish_reasons", &[ending]);
}

fn deliver(event: &hearth_agent_core::AgentEvent, on_delta: &mut (dyn FnMut(&str) + Send)) -> bool {
    if event.kind == AgentEventKind::AssistantDelta
        && let Ok(delta) = event.decode_payload::<serde_json::Value>()
        && let Some(text) = delta["content"].as_str()
    {
        on_delta(text);
        return true;
    }
    false
}

/// Every configured model, by name.
#[derive(Clone, Default)]
pub struct Models {
    by_name: HashMap<String, Arc<Model>>,
    default: Option<String>,
    compressor: Option<String>,
    evaluation_grants_required: bool,
}

impl Models {
    pub fn from_config(
        models: &[ModelConfig],
        default: Option<&str>,
        compressor: Option<&str>,
    ) -> Result<Self> {
        let mut by_name = HashMap::new();
        for config in models {
            if by_name.contains_key(&config.name) {
                return Err(Error::Invalid(format!(
                    "model {} is configured twice",
                    config.name
                )));
            }
            by_name.insert(config.name.clone(), Arc::new(Model::build(config.clone())?));
        }
        let default = default
            .map(str::to_owned)
            .or_else(|| models.first().map(|m| m.name.clone()));
        let compressor = compressor.map(str::to_owned).or_else(|| default.clone());
        for name in default.iter().chain(compressor.iter()) {
            if !by_name.contains_key(name) {
                return Err(Error::Invalid(format!("model {name} is not configured")));
            }
        }
        Ok(Self {
            by_name,
            default,
            compressor,
            evaluation_grants_required: false,
        })
    }

    pub fn get(&self, name: &str) -> Option<Arc<Model>> {
        self.by_name.get(name).cloned()
    }

    /// Require durable evaluation-grant admission on every configured route.
    ///
    /// # Errors
    /// Refuses activation after a model was shared: all callers must receive
    /// the protected registry before it is cloned or handed to a thread.
    pub fn require_evaluation_grants(mut self, pool: deadpool_postgres::Pool) -> Result<Self> {
        if self
            .by_name
            .values()
            .any(|model| Arc::strong_count(model) != 1)
        {
            return Err(Error::Invalid(
                "evaluation grants must be enabled before model routes are shared".into(),
            ));
        }
        let funding = Arc::new(crate::evaluation_funding::Funding::new(pool));
        for model in self.by_name.values_mut() {
            let model = Arc::get_mut(model).ok_or_else(|| {
                Error::Internal("evaluation model route became shared during activation".into())
            })?;
            *model = Model::build_with_output_limit(
                model.config.clone(),
                Some(model.config.max_output_tokens),
            )?;
            model.evaluation_funding = Some(funding.clone());
        }
        self.evaluation_grants_required = true;
        Ok(self)
    }

    /// Whether every model route requires evaluation-only grant admission.
    pub fn evaluation_grants_required(&self) -> bool {
        self.evaluation_grants_required
    }

    pub fn default_name(&self) -> Option<&str> {
        self.default.as_deref()
    }

    pub fn compressor(&self) -> Option<Arc<Model>> {
        self.compressor.as_deref().and_then(|name| self.get(name))
    }

    /// Every model's name, sorted.
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.by_name.keys().cloned().collect();
        names.sort();
        names
    }
}

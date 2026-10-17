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
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use hearth_agent_core::{AgentEventKind, EventSink};
use hearth_agent_provider_http::{
    AnthropicConfig, AnthropicModel, HttpModel, OpenAiCompatibleConfig, OpenAiCompatibleModel,
    OpenAiResponsesConfig, OpenAiResponsesModel,
};
use hearth_agent_transport::{
    ChatMessage, ChatRole, ProviderAttempt, RecoveryCapability, ToolChoice, TraceContext,
    tower::Service,
};
use serde::Deserialize;

use crate::{Error, Result};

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
    pub cost_micros: i64,
}

/// What a completed call returned.
#[derive(Clone, Debug)]
pub struct Reply {
    pub text: String,
    /// Tools the model asked to call, in order.
    pub tool_calls: Vec<hearth_agent_transport::ProviderToolCall>,
    pub usage: Usage,
    pub truncated: bool,
}

pub struct Model {
    pub config: ModelConfig,
    client: HttpModel,
}

impl Model {
    fn build(config: ModelConfig) -> Result<Self> {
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
            ModelKind::OpenaiCompatible => HttpModel::OpenAiCompatible(
                OpenAiCompatibleModel::new(
                    OpenAiCompatibleConfig::new(
                        config.base_url.clone(),
                        config.model.clone(),
                        timeout,
                    )
                    .with_api_key(key)
                    .with_prompt_cache(config.caches_prompt()),
                )
                .map_err(invalid)?,
            ),
            ModelKind::OpenaiResponses => HttpModel::OpenAiResponses(
                OpenAiResponsesModel::new(
                    OpenAiResponsesConfig::new(
                        config.base_url.clone(),
                        config.model.clone(),
                        timeout,
                    )
                    .with_api_key(key),
                )
                .map_err(invalid)?,
            ),
        };
        Ok(Self { config, client })
    }

    /// One model call: `system`, then `user`, streaming the reply's text to
    /// `on_delta` as it arrives. A call is never retried here: the caller
    /// records each attempt in the ledger.
    pub async fn complete(
        &self,
        system: &str,
        user: &str,
        idempotency_key: &str,
        on_delta: &mut (dyn FnMut(&str) + Send),
    ) -> std::result::Result<Reply, String> {
        self.converse(
            vec![
                ChatMessage::text(ChatRole::System, system),
                ChatMessage::text(ChatRole::User, user),
            ],
            Vec::new(),
            idempotency_key,
            on_delta,
        )
        .await
    }

    /// One model call over a whole conversation, with tools on offer.
    pub async fn converse(
        &self,
        messages: Vec<ChatMessage>,
        tools: Vec<hearth_agent_tools::ToolDefinition>,
        idempotency_key: &str,
        on_delta: &mut (dyn FnMut(&str) + Send),
    ) -> std::result::Result<Reply, String> {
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
        let mut deltas_open = true;
        let result = loop {
            tokio::select! {
                result = &mut call => break result,
                event = stream.recv(), if deltas_open => match event {
                    Some(event) => deliver(&event, on_delta),
                    None => deltas_open = false,
                },
            }
        };
        // The call's sink is gone with it; whatever it buffered still counts.
        while let Some(event) = stream.recv().await {
            deliver(&event, on_delta);
        }
        let response = result.map_err(|e| format!("{e:?}"))?;
        Ok(Reply {
            text: response.message,
            tool_calls: response.tool_calls,
            usage: self.usage(response.provider_usage.as_ref()),
            truncated: response.output_truncated,
        })
    }

    /// Provider usage normalized for budgets and priced. Anthropic reports
    /// cached input apart from `input_tokens`; OpenAI includes it.
    pub fn usage(&self, reported: Option<&hearth_agent_transport::ProviderUsage>) -> Usage {
        let Some(reported) = reported else {
            return Usage::default();
        };
        let n = |v: Option<u64>| v.map(|v| i64::try_from(v).unwrap_or(i64::MAX));
        let (input, output, read, write) = (
            n(reported.input_tokens),
            n(reported.output_tokens),
            n(reported.cached_input_tokens),
            n(reported.cache_creation_input_tokens),
        );
        let (uncached, all_input) = match self.config.kind {
            ModelKind::Anthropic => {
                let uncached = input.unwrap_or(0);
                (uncached, uncached + read.unwrap_or(0) + write.unwrap_or(0))
            }
            ModelKind::OpenaiCompatible | ModelKind::OpenaiResponses => {
                let all = input.unwrap_or(0);
                ((all - read.unwrap_or(0) - write.unwrap_or(0)).max(0), all)
            }
        };
        let c = &self.config;
        let cost = uncached as f64 * c.input_usd_per_mtok
            + output.unwrap_or(0) as f64 * c.output_usd_per_mtok
            + read.unwrap_or(0) as f64 * c.cache_read_usd_per_mtok
            + write.unwrap_or(0) as f64 * c.cache_write_usd_per_mtok;
        Usage {
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: read,
            cache_write_tokens: write,
            total_tokens: all_input + output.unwrap_or(0),
            // usd per million tokens × tokens = micro-dollars.
            cost_micros: cost.round() as i64,
        }
    }
}

fn deliver(event: &hearth_agent_core::AgentEvent, on_delta: &mut (dyn FnMut(&str) + Send)) {
    if event.kind == AgentEventKind::AssistantDelta
        && let Ok(delta) = event.decode_payload::<serde_json::Value>()
        && let Some(text) = delta["content"].as_str()
    {
        on_delta(text);
    }
}

/// Every configured model, by name.
#[derive(Clone, Default)]
pub struct Models {
    by_name: HashMap<String, Arc<Model>>,
    default: Option<String>,
    compressor: Option<String>,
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
        })
    }

    pub fn get(&self, name: &str) -> Option<Arc<Model>> {
        self.by_name.get(name).cloned()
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

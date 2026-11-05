//! # hearth-agent-tools
//!
//! Typed tool trait and heterogeneous registry — nanocodex adoption Phase 4.
//!
//! ## Provenance (Apache-2.0 §4)
//!
//! Derived from nanocodex `crates/nanocodex-tools/src/runtime.rs` (the
//! `Tool`/`ToolInput`/`ToolExecution`/`Tools` subset), pinned at commit
//! `81386c9885c96c91fba235d634e391b198e660f1`
//! (<https://github.com/gakonst/nanocodex>, `MIT OR Apache-2.0`,
//! Copyright (c) 2026 Nanocodex Contributors). Vendored reference source
//! lives at `third_party/nanocodex/`; see its `PROVENANCE.md`.
//!
//! **Modifications from upstream:**
//! - `ToolExecution` is text + execution/cleanup evidence and typed projection facts;
//!   upstream's image outputs, code-mode values, and process traces arrive
//!   with the phases that emit them (5/6), not speculatively.
//! - `ToolContext` carries session/call ids only — no Responses history.
//! - No built-in web-search/image-generation tools ship in this crate;
//!   `ToolsBuilder::without_defaults()` is kept for API parity and becomes
//!   meaningful when built-ins land.
//! - `Tool::name` returns `&str` (not `&'static str`) so the monolith can
//!   wrap its existing registry tools, whose names are not static.
//!
//! Ported unchanged: the trait shape, `ToolInput::decode_json` over raw
//! JSON, and `ToolsBuildError`'s name-validation rules (empty, duplicate,
//! definition mismatch — all fail at build time, not call time).
//!
//! This crate is a FACADE TARGET, not a rewrite: the monolith's 8,110-LOC
//! registry keeps its behaviour and capability checks; the adapter that
//! wraps it lives in `src/tools/agent_tools_facade.rs`.

use std::collections::HashSet;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::Value;

/// Hard constitutional ceiling for capabilities callable by one model.
pub const MAX_MODEL_VISIBLE_TOOLS: usize = 40;

/// Re-exported so `#[tool]` output resolves through this crate.
#[cfg(feature = "schema")]
pub use hearth_agent_tools_macros::tool;

mod execution;
pub mod skills;
mod tool_policy;

pub use execution::{
    CleanupStatus, ExecutionPhase, ExecutorExecutionEvidence, ToolExecution, ToolOutcome,
    EXECUTOR_EXECUTION_EVIDENCE_SCHEMA, TOOL_EXECUTION_SCHEMA,
};

pub use tool_policy::{
    ToolPolicy, ToolPolicyDecision, ToolPolicyDisposition, ToolPolicyEvidence,
    TOOL_POLICY_DECISION_SCHEMA,
};

/// Governed code-mode wire and nested-call policy. The host supplies execution.
#[cfg(feature = "code-mode")]
pub mod code_mode;

/// Deferred-tool discovery with BM25 `tool_search` (nanocodex adoption
/// Phase 6). Sans-transport: catalog, activation-on-search, and a
/// dependency-free Okapi BM25. MCP transports land separately.
#[cfg(feature = "tool-search")]
pub mod tool_search;

/// MCP server configuration + build-time validation (nanocodex adoption
/// Phase 6). Sans-transport: a validated [`mcp_config::McpServerSet`] the
/// embedder discovers over its own governed transport; secrets resolve only
/// by an explicit embedder step.
#[cfg(feature = "mcp")]
pub mod mcp_config;

/// Sans-IO MCP client protocol core (nanocodex adoption Phase 6): JSON-RPC
/// handshake, paginated discovery, and tool-call shapes with fail-closed
/// envelope/ordering checks. The embedder supplies the governed byte
/// transport.
#[cfg(feature = "mcp")]
pub mod mcp_protocol;

/// Type declarations for model-visible MCP tools.
#[cfg(feature = "mcp")]
pub mod mcp_types;

/// Lazy MCP host state machine. It creates protocol sessions only after an
/// explicit discovery or tool-search demand; it never starts a process or
/// opens a socket itself.
#[cfg(feature = "mcp")]
pub mod mcp_host;

#[cfg(feature = "schema")]
#[doc(hidden)]
pub mod __private {
    pub use async_trait::async_trait;
    pub use schemars;
    pub use serde;

    /// JSON Schema for `T` as a plain value.
    pub fn schema_for<T: schemars::JsonSchema>() -> serde_json::Value {
        let schema = schemars::gen::SchemaGenerator::default().into_root_schema_for::<T>();
        serde_json::to_value(schema).unwrap_or_else(|_| serde_json::json!({}))
    }
}

/// How a tool's cleared output can be brought back after microcompaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RestorePolicy {
    /// The output is gone once cleared; the stub is all that remains.
    #[default]
    None,
    /// The tool is idempotent and read-only: re-running the recorded call
    /// reproduces the output.
    ReRun,
    /// The host retained the full output under a receipt (spill store);
    /// the stub names it.
    FromReceipt,
}

/// A tool's declaration of whether its stale outputs may be cleared from
/// the model-visible transcript before a full compaction, and how they
/// come back. Host metadata only: it never reaches the provider wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ToolCompaction {
    pub clearable: bool,
    pub restore: RestorePolicy,
}

impl ToolCompaction {
    /// Read-only, idempotent output: clear freely, re-run to restore.
    pub const RERUNNABLE: Self = Self {
        clearable: true,
        restore: RestorePolicy::ReRun,
    };
    /// Clearable, restorable only from the host's receipt.
    pub const RECEIPTED: Self = Self {
        clearable: true,
        restore: RestorePolicy::FromReceipt,
    };
    /// Never cleared by microcompaction.
    pub const PINNED: Self = Self {
        clearable: false,
        restore: RestorePolicy::None,
    };
}

/// Model-visible tool definition: name, description, parameter schema.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    /// JSON Schema for the arguments object.
    pub parameters: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
    /// Microcompaction declaration. Skipped on the wire so the serialized
    /// definition, and therefore the provider prompt prefix, is unchanged.
    #[serde(skip)]
    pub compaction: Option<ToolCompaction>,
}

impl ToolDefinition {
    #[must_use]
    pub fn function(
        name: impl Into<String>,
        description: impl Into<String>,
        parameters: Value,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            parameters,
            output_schema: None,
            compaction: None,
        }
    }

    #[must_use]
    pub fn with_output_schema(mut self, schema: Value) -> Self {
        self.output_schema = Some(schema);
        self
    }

    /// Declares how microcompaction may treat this tool's outputs.
    #[must_use]
    pub fn with_compaction(mut self, compaction: ToolCompaction) -> Self {
        self.compaction = Some(compaction);
        self
    }
}

/// Canonical input presented to a tool call.
pub enum ToolInput {
    /// Raw JSON function arguments, decoded lazily.
    Function(Box<RawValue>),
    /// Freeform text input.
    Freeform(String),
}

impl ToolInput {
    /// Builds function input from a JSON value (convenience for callers).
    ///
    /// # Errors
    ///
    /// Returns an error when the value cannot be re-encoded.
    pub fn function(value: &Value) -> Result<Self, serde_json::Error> {
        Ok(Self::Function(RawValue::from_string(value.to_string())?))
    }

    /// Borrows raw JSON function arguments.
    ///
    /// # Errors
    ///
    /// Returns an error for freeform input.
    pub fn function_json(&self) -> Result<&RawValue, ToolInputError> {
        match self {
            Self::Function(input) => Ok(input),
            Self::Freeform(_) => Err(ToolInputError::ExpectedFunction),
        }
    }

    /// Decodes JSON function arguments into a caller-selected type.
    ///
    /// # Errors
    ///
    /// Returns an error for freeform input or invalid JSON arguments.
    pub fn decode_json<T: DeserializeOwned>(&self) -> Result<T, ToolInputError> {
        serde_json::from_str(self.function_json()?.get()).map_err(ToolInputError::Decode)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ToolInputError {
    #[error("tool expected JSON function arguments, got freeform input")]
    ExpectedFunction,
    #[error("invalid tool arguments")]
    Decode(#[source] serde_json::Error),
}

/// Per-call execution context.
#[derive(Clone, Copy, Debug)]
pub struct ToolContext<'a> {
    pub session_id: &'a str,
    pub call_id: &'a str,
}

/// Trusted result metadata without a call id. The executor binds each fact to
/// the actual provider call id, preventing tools from aliasing another call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "fact", rename_all = "snake_case")]
pub enum ToolProjectionFact {
    VersionedRead {
        resource_key: String,
        generation: u64,
    },
}

/// A model-visible tool in the heterogeneous registry.
#[async_trait::async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn definition(&self) -> ToolDefinition;
    async fn execute(&self, input: ToolInput, context: ToolContext<'_>) -> ToolExecution;
}

/// Validated, immutable tool set.
pub struct Tools {
    registered: Vec<Arc<dyn Tool>>,
}

impl Tools {
    #[must_use]
    pub fn builder() -> ToolsBuilder {
        ToolsBuilder::default()
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Arc<dyn Tool>> {
        self.registered.iter().find(|tool| tool.name() == name)
    }

    #[must_use]
    pub fn definitions(&self) -> Vec<ToolDefinition> {
        self.registered
            .iter()
            .map(|tool| tool.definition())
            .collect()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.registered.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.registered.is_empty()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ToolsBuildError {
    #[error("registered {registered} model-visible tools; constitutional ceiling is {maximum}")]
    TooManyTools { registered: usize, maximum: usize },
    #[error("tool name must not be empty")]
    EmptyName,
    #[error("tool name `{0}` is registered more than once")]
    DuplicateName(Box<str>),
    #[error("registered tool name `{registered}` does not match definition name `{definition}`")]
    DefinitionName {
        registered: Box<str>,
        definition: Box<str>,
    },
}

/// Builder validating the tool set before anything becomes callable.
#[derive(Default)]
pub struct ToolsBuilder {
    registered: Vec<Arc<dyn Tool>>,
}

impl ToolsBuilder {
    /// Starts from an empty built-in set. No built-ins ship in this crate
    /// yet; kept for API parity with upstream and forward compatibility —
    /// callers written against it stay correct when built-ins land.
    #[must_use]
    pub fn without_defaults(self) -> Self {
        self
    }

    #[must_use]
    pub fn tool<T: Tool + 'static>(mut self, tool: T) -> Self {
        self.registered.push(Arc::new(tool));
        self
    }

    #[must_use]
    pub fn tool_arc(mut self, tool: Arc<dyn Tool>) -> Self {
        self.registered.push(tool);
        self
    }

    /// Validates names and definitions, failing closed on any mismatch.
    ///
    /// # Errors
    ///
    /// Empty names, duplicate names, and definition/name mismatches are
    /// build-time errors — a misconfigured registry never becomes callable.
    pub fn build(self) -> Result<Tools, ToolsBuildError> {
        if self.registered.len() > MAX_MODEL_VISIBLE_TOOLS {
            return Err(ToolsBuildError::TooManyTools {
                registered: self.registered.len(),
                maximum: MAX_MODEL_VISIBLE_TOOLS,
            });
        }
        let mut seen: HashSet<String> = HashSet::new();
        for tool in &self.registered {
            let name = tool.name().to_owned();
            if name.is_empty() {
                return Err(ToolsBuildError::EmptyName);
            }
            let definition = tool.definition();
            if definition.name != name {
                return Err(ToolsBuildError::DefinitionName {
                    registered: name.into_boxed_str(),
                    definition: definition.name.into_boxed_str(),
                });
            }
            if !seen.insert(name.clone()) {
                return Err(ToolsBuildError::DuplicateName(name.into_boxed_str()));
            }
        }
        Ok(Tools {
            registered: self.registered,
        })
    }
}

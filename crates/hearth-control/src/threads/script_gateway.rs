//! Scoped dispatch boundary for journaled outside tools. Transport and secrets
//! belong to the implementing gateway, never to the script or its snapshot.
use std::sync::Arc;

use async_trait::async_trait;
use hearth_agent_tools::ToolDefinition;
use serde_json::Value;
use uuid::Uuid;

use super::{Thread, ThreadRow, Threads};
use crate::tools::{Class, Replay, Spec};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct GatewayScope {
    pub team: Uuid,
    pub machine: Uuid,
    pub starter: Uuid,
}

impl GatewayScope {
    pub(super) fn thread(thread: &Thread) -> Self {
        Self {
            team: thread.team_id,
            machine: thread.machine_id,
            starter: thread.started_by,
        }
    }
    pub(super) fn row(row: &ThreadRow) -> Self {
        Self {
            team: row.team,
            machine: row.machine,
            starter: row.started_by,
        }
    }
}

/// A gateway's knowledge of a call after admission. An interrupted or failed
/// transport must use `Uncertain` if the remote effect might have occurred.
#[derive(Debug)]
pub enum GatewayOutcome {
    Completed { result: Value, is_error: bool },
    NotDispatched,
    Uncertain,
}

/// An owned gateway slot held from before admission through dispatch.
pub struct GatewayPermit {
    _guard: Box<dyn Send>,
    owner: Option<Arc<()>>,
}

impl GatewayPermit {
    /// Wrap a gateway-owned reservation; use `()` when no slot is needed.
    pub fn new(guard: impl Send + 'static) -> Self {
        Self {
            _guard: Box::new(guard),
            owner: None,
        }
    }

    pub(super) fn bound(guard: impl Send + 'static, owner: Arc<()>) -> Self {
        Self {
            _guard: Box::new(guard),
            owner: Some(owner),
        }
    }

    pub(super) fn belongs_to(&self, owner: &Arc<()>) -> bool {
        self.owner
            .as_ref()
            .is_some_and(|bound| Arc::ptr_eq(bound, owner))
    }
}

/// Operator-composed gateway. Implementations own scope isolation, input
/// validation, credentials, transport, and bounded response handling.
#[async_trait]
pub trait ScriptGateway: Send + Sync {
    /// Definitions visible to exactly this team, machine and thread starter.
    fn catalog(&self, scope: GatewayScope) -> Vec<ToolDefinition>;
    /// Names that a team administrator may name in an approval rule.
    fn team_tool_names(&self, team: Uuid) -> Vec<String>;
    /// Validate against the current, scoped schema without dispatching.
    fn validate(&self, scope: GatewayScope, name: &str, arguments: &Value) -> bool;
    /// Wait for dispatch capacity before Hearth's final policy and access check.
    async fn reserve(&self, _scope: GatewayScope, _name: &str) -> Option<GatewayPermit> {
        Some(GatewayPermit::new(()))
    }
    /// Called only after Hearth commits `tool.started` and rechecks policy.
    async fn dispatch(
        &self,
        scope: GatewayScope,
        thread: Uuid,
        call_id: &str,
        name: &str,
        arguments: &Value,
        permit: GatewayPermit,
    ) -> GatewayOutcome;
}

fn eligible_name(name: &str) -> bool {
    name.starts_with("mcp__")
        && name.len() <= 200
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

impl Threads {
    /// Explicit composition only: this does not enable customer `exec`.
    pub fn with_script_gateway(self, gateway: Arc<dyn ScriptGateway>) -> Self {
        self.configure(|inner| inner.script_gateway = Some(gateway))
    }

    pub(super) fn gateway_specs(&self, scope: GatewayScope) -> Vec<Spec> {
        let Some(gateway) = &self.inner.script_gateway else {
            return Vec::new();
        };
        let definitions = gateway.catalog(scope);
        if definitions.len() > 256 {
            return Vec::new();
        }
        let mut counts = std::collections::HashMap::new();
        for definition in &definitions {
            *counts.entry(definition.name.as_str()).or_insert(0usize) += 1;
        }
        let existing = self.specs();
        definitions
            .iter()
            .filter(|definition| {
                eligible_name(&definition.name)
                    && definition.description.len() <= 8192
                    && definition.parameters.is_object()
                    && counts[definition.name.as_str()] == 1
                    && !existing.iter().any(|spec| spec.name == definition.name)
            })
            .map(|definition| Spec {
                name: definition.name.clone().into(),
                description: definition.description.clone().into(),
                parameters: definition.parameters.clone(),
                class: Class::Outside,
                changes: true,
                machine: false,
                replay: Replay::Never,
            })
            .collect()
    }

    /// Add reference types only for MCP tools that survived this thread's
    /// catalog and configuration filters. Types are not authorization.
    pub(super) fn add_script_tool_types(&self, scope: GatewayScope, specs: &mut [Spec]) {
        const MAX_DECLARATION_BYTES: usize = 64 * 1024;
        let Some(exec) = specs.iter().position(|spec| spec.name == "exec") else {
            return;
        };
        let Some(gateway) = &self.inner.script_gateway else {
            return;
        };
        let registered = self.gateway_specs(scope);
        let definitions: Vec<_> = gateway
            .catalog(scope)
            .into_iter()
            .filter(|definition| {
                registered.iter().any(|spec| spec.name == definition.name)
                    && specs.iter().any(|spec| spec.name == definition.name)
            })
            .collect();
        if definitions.is_empty() {
            return;
        }
        let declaration = hearth_agent_tools::mcp_types::generate_tool_types(&definitions);
        let note = match declaration {
            Ok(types) if types.len() <= MAX_DECLARATION_BYTES => format!(
                "\nMCP tool signatures below are reference types, not authorization or executable TypeScript. Write scripts using Hearth's supported JavaScript-shaped subset. Each call is checked and may require approval.\n{types}"
            ),
            _ => "\nMCP tool signatures are unavailable because their schemas exceed the declaration limits; use the selected tool schemas and expect unknown result types.".to_owned(),
        };
        specs[exec].description = format!("{}{note}", specs[exec].description).into();
    }

    pub(super) fn gateway_for(
        &self,
        thread: &Thread,
        name: &str,
    ) -> Option<&Arc<dyn ScriptGateway>> {
        let gateway = self.inner.script_gateway.as_ref()?;
        self.gateway_specs(GatewayScope::thread(thread))
            .iter()
            .any(|spec| spec.name == name)
            .then_some(gateway)
    }

    pub(crate) fn gateway_names_for_team(&self, team: Uuid) -> Vec<String> {
        self.inner
            .script_gateway
            .as_ref()
            .map_or_else(Vec::new, |gateway| {
                let existing = self.specs();
                gateway
                    .team_tool_names(team)
                    .into_iter()
                    .filter(|name| {
                        eligible_name(name) && !existing.iter().any(|spec| spec.name == *name)
                    })
                    .collect()
            })
    }
}

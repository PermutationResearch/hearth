//! Bind an activated MCP client to one Hearth execution scope. The transport
//! lives in the control plane and is never passed to the guest script.
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use hearth_agent_tools::ToolDefinition;
use hearth_agent_tools::mcp_host::{LazyMcpHost, McpHostState};
use serde_json::Value;
use uuid::Uuid;

use super::script_gateway::{GatewayOutcome, GatewayPermit, GatewayScope, ScriptGateway};
use crate::{Error, Result};

/// A transport failure does not establish whether the server ran the call.
#[derive(Clone, Copy, Debug)]
pub struct McpTransportError;

/// A gateway-owned transport for a previously discovered server. It must
/// attach any credentials internally and must not put them in tool arguments.
#[async_trait]
pub trait McpTransport: Send + Sync {
    async fn send(
        &self,
        server: &str,
        message: Value,
    ) -> std::result::Result<Value, McpTransportError>;
}

/// One activated catalog, scoped to a team, machine and thread starter.
pub struct McpGateway {
    scope: GatewayScope,
    definitions: Vec<ToolDefinition>,
    host: Mutex<LazyMcpHost>,
    transport: Arc<dyn McpTransport>,
    slot: Arc<tokio::sync::Mutex<()>>,
    permit_owner: Arc<()>,
}

impl McpGateway {
    /// Compile activated input schemas before the gateway is used by a turn.
    /// Unsupported or externally resolved schemas fail construction.
    pub fn new(
        scope: GatewayScope,
        mut host: LazyMcpHost,
        transport: Arc<dyn McpTransport>,
    ) -> Result<Self> {
        if host.state() != McpHostState::Ready {
            return Err(Error::Invalid("MCP discovery is not complete".into()));
        }
        let definitions = host.available_definitions();
        if definitions.is_empty() || definitions.len() > 256 {
            return Err(Error::Invalid(
                "MCP gateway requires 1..=256 activated tools".into(),
            ));
        }
        for definition in &definitions {
            host.prepare_tool_schema(&definition.name)
                .map_err(|_| Error::Invalid("MCP tool schema is unusable".into()))?;
        }
        Ok(Self {
            scope,
            definitions,
            host: Mutex::new(host),
            transport,
            slot: Arc::new(tokio::sync::Mutex::new(())),
            permit_owner: Arc::new(()),
        })
    }
}

#[async_trait]
impl ScriptGateway for McpGateway {
    fn catalog(&self, scope: GatewayScope) -> Vec<ToolDefinition> {
        if self.scope == scope {
            self.definitions.clone()
        } else {
            Vec::new()
        }
    }

    fn team_tool_names(&self, team: Uuid) -> Vec<String> {
        if self.scope.team == team {
            self.definitions
                .iter()
                .map(|tool| tool.name.clone())
                .collect()
        } else {
            Vec::new()
        }
    }

    fn validate(&self, scope: GatewayScope, name: &str, arguments: &Value) -> bool {
        if self.scope != scope {
            return false;
        }
        let Some(arguments) = arguments.as_object() else {
            return false;
        };
        self.host
            .lock()
            .is_ok_and(|mut host| host.validate_tool_arguments(name, arguments).is_ok())
    }

    async fn reserve(&self, scope: GatewayScope, name: &str) -> Option<GatewayPermit> {
        if self.scope != scope || !self.definitions.iter().any(|tool| tool.name == name) {
            return None;
        }
        Some(GatewayPermit::bound(
            self.slot.clone().lock_owned().await,
            self.permit_owner.clone(),
        ))
    }

    async fn dispatch(
        &self,
        scope: GatewayScope,
        _thread: Uuid,
        _call_id: &str,
        name: &str,
        arguments: &Value,
        permit: GatewayPermit,
    ) -> GatewayOutcome {
        if self.scope != scope || !permit.belongs_to(&self.permit_owner) {
            return GatewayOutcome::NotDispatched;
        }
        let Some(arguments) = arguments.as_object() else {
            return GatewayOutcome::NotDispatched;
        };
        let request = match self.host.lock() {
            Ok(mut host) => match host.tool_call_request(name, arguments.clone()) {
                Ok(request) => request,
                Err(_) => return GatewayOutcome::NotDispatched,
            },
            Err(_) => return GatewayOutcome::NotDispatched,
        };
        let response = match self.transport.send(&request.server, request.message).await {
            Ok(response) => response,
            Err(_) => return GatewayOutcome::Uncertain,
        };
        let result = match self.host.lock() {
            Ok(mut host) => match host.accept_tool_call(&request.server, &response) {
                Ok(result) => result,
                Err(_) => return GatewayOutcome::Uncertain,
            },
            Err(_) => return GatewayOutcome::Uncertain,
        };
        drop(permit);
        GatewayOutcome::Completed {
            result: result.raw,
            is_error: result.parsed.is_error,
        }
    }
}

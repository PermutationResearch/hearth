use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use hearth_agent_transport::tower::Service;
use hearth_agent_transport::{ChatResponse, ProviderAttempt, TransportError};

use crate::{OpenAiCompatibleConfig, OpenAiCompatibleModel, ProviderDispatchJournal};

/// Dedicated profile for llama-server, vLLM, LM Studio, and compatible local
/// gateways. Model weights and server lifetime remain outside the harness.
#[derive(Clone, Debug)]
pub struct LocalHttpConfig {
    pub base_url: String,
    pub model: String,
    pub request_timeout: Duration,
}

impl LocalHttpConfig {
    #[must_use]
    pub fn new(
        base_url: impl Into<String>,
        model: impl Into<String>,
        request_timeout: Duration,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            model: model.into(),
            request_timeout,
        }
    }
}

#[derive(Clone)]
pub struct LocalHttpModel(OpenAiCompatibleModel);

impl LocalHttpModel {
    pub fn new(config: LocalHttpConfig) -> Result<Self, TransportError> {
        Ok(Self(OpenAiCompatibleModel::new(
            OpenAiCompatibleConfig::new(config.base_url, config.model, config.request_timeout),
        )?))
    }

    pub fn with_journal(
        config: LocalHttpConfig,
        journal: Arc<dyn ProviderDispatchJournal>,
    ) -> Result<Self, TransportError> {
        Ok(Self(OpenAiCompatibleModel::with_journal(
            OpenAiCompatibleConfig::new(config.base_url, config.model, config.request_timeout),
            journal,
        )?))
    }
}

impl Service<ProviderAttempt> for LocalHttpModel {
    type Response = ChatResponse;
    type Error = TransportError;
    type Future = Pin<Box<dyn Future<Output = Result<ChatResponse, TransportError>> + Send>>;

    fn poll_ready(&mut self, context: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.0.poll_ready(context)
    }

    fn call(&mut self, attempt: ProviderAttempt) -> Self::Future {
        self.0.call(attempt)
    }
}

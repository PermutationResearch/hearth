//! Host-selectable HTTP adapters behind the provider-neutral `Model` seam.
//!
//! One deep HTTP module owns limits, redirects, credentials, journaling, and
//! boundary-outcome classification. Small codecs own provider wire formats.
//! Retry and reconciliation remain in `hearth-agent-transport`; CLIs and product
//! hosts own configuration and durable journal implementations.

mod akv;
mod anthropic;
/// Entry points for the fuzz targets in the repository's `fuzz/` workspace,
/// compiled only under `cargo fuzz` (`--cfg fuzzing`). Not part of the API.
#[cfg(fuzzing)]
#[doc(hidden)]
pub mod fuzzing;
mod generic;
mod local;
#[cfg(all(feature = "native-http", not(target_arch = "wasm32")))]
mod native;
mod openai;
mod responses;
mod transport;

pub use akv::{AkvCachePolicy, AkvPolicyError};
pub use anthropic::{AnthropicConfig, AnthropicModel};
pub use generic::{
    GenericHttpConfig, GenericHttpModel, HttpCodec, HttpResponseMode, ProviderAcceptedEvidence,
    ProviderDispatchJournal, ProviderFinishEvidence, ProviderIntentEvidence, ProviderStreamEvent,
    SseDecoder, SseFrame, DEFAULT_MAX_ERROR_PREVIEW_BYTES, DEFAULT_MAX_REQUEST_BODY_BYTES,
    DEFAULT_MAX_RESPONSE_BODY_BYTES,
};
pub use local::{LocalHttpConfig, LocalHttpModel};
#[cfg(all(feature = "native-http", not(target_arch = "wasm32")))]
pub use native::ReqwestTransport;
pub use openai::{OpenAiCompatibleConfig, OpenAiCompatibleModel};
pub use responses::{OpenAiResponsesConfig, OpenAiResponsesModel};
pub use transport::{
    HttpChunkFuture, HttpDispatchBoundary, HttpDispatchError, HttpDispatchFuture, HttpRequest,
    HttpResponse, StreamingHttpBody, StreamingHttpTransport,
};

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use hearth_agent_transport::tower::Service;
use hearth_agent_transport::{ChatResponse, ProviderAttempt, TransportError};

/// Closed set of built-in HTTP adapters for hosts that select providers at
/// runtime. Custom codecs use [`GenericHttpModel`] directly.
#[derive(Clone)]
pub enum HttpModel {
    OpenAiCompatible(OpenAiCompatibleModel),
    OpenAiResponses(OpenAiResponsesModel),
    Anthropic(AnthropicModel),
    Local(LocalHttpModel),
}

impl Service<ProviderAttempt> for HttpModel {
    type Response = ChatResponse;
    type Error = TransportError;
    type Future = Pin<Box<dyn Future<Output = Result<ChatResponse, TransportError>> + Send>>;

    fn poll_ready(&mut self, context: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        match self {
            Self::OpenAiCompatible(model) => model.poll_ready(context),
            Self::OpenAiResponses(model) => model.poll_ready(context),
            Self::Anthropic(model) => model.poll_ready(context),
            Self::Local(model) => model.poll_ready(context),
        }
    }

    fn call(&mut self, attempt: ProviderAttempt) -> Self::Future {
        match self {
            Self::OpenAiCompatible(model) => model.call(attempt),
            Self::OpenAiResponses(model) => model.call(attempt),
            Self::Anthropic(model) => model.call(attempt),
            Self::Local(model) => model.call(attempt),
        }
    }
}

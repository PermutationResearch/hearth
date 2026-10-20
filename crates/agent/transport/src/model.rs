//! Stable provider-neutral model seam.
//!
//! A model adapter receives [`ProviderAttempt`] values and returns the
//! provider-neutral [`ChatResponse`]. Wire formats, credentials, HTTP/TLS,
//! local sockets, and replay belong in adapters behind this interface. The
//! blanket implementation keeps existing Tower services source-compatible
//! while giving future adapters a named contract that is not provider-owned.

use std::future::Future;

use tower::Service;

use crate::{ChatResponse, ProviderAttempt, TransportError};

/// One provider-neutral model adapter.
pub trait Model: Send {
    type Future: Future<Output = Result<ChatResponse, TransportError>> + Send;

    fn complete(&mut self, attempt: ProviderAttempt) -> Self::Future;
}

impl<S> Model for S
where
    S: Service<ProviderAttempt, Response = ChatResponse, Error = TransportError> + Send,
    S::Future: Send,
{
    type Future = S::Future;

    fn complete(&mut self, attempt: ProviderAttempt) -> Self::Future {
        self.call(attempt)
    }
}

#[cfg(test)]
mod tests {
    use std::future;

    use tower::Service;

    use super::Model;
    use crate::{ChatResponse, ProviderAttempt, TransportError};

    struct Fake;

    impl Service<ProviderAttempt> for Fake {
        type Response = ChatResponse;
        type Error = TransportError;
        type Future = future::Ready<Result<ChatResponse, TransportError>>;

        fn poll_ready(
            &mut self,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Result<(), Self::Error>> {
            std::task::Poll::Ready(Ok(()))
        }

        fn call(&mut self, _: ProviderAttempt) -> Self::Future {
            future::ready(Ok(ChatResponse {
                message: "ok".to_owned(),
                tool_calls: Vec::new(),
                total_tokens: None,
                provider_usage: None,
                time_to_first_token_ms: None,
                reasoning: Vec::new(),
                usage: Default::default(),
                output_truncated: false,
                output_stop: None,
            }))
        }
    }

    fn assert_model<M: Model>() {}

    #[test]
    fn tower_adapters_implement_the_stable_model_seam() {
        assert_model::<Fake>();
    }
}

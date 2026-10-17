use std::sync::Arc;

use crate::{
    HttpChunkFuture, HttpDispatchError, HttpDispatchFuture, HttpRequest, HttpResponse,
    StreamingHttpBody, StreamingHttpTransport,
};

/// Native socket/TLS adapter. Compiled only by the `native-http` feature.
#[derive(Clone)]
pub struct ReqwestTransport {
    client: reqwest::Client,
}

impl ReqwestTransport {
    pub fn new() -> Result<Self, HttpDispatchError> {
        // reqwest is built without a crypto provider (Hearth uses rustls with
        // ring); install it if the process has not already.
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| {
                HttpDispatchError::not_dispatched(format!(
                    "provider HTTP client could not be constructed: {error}"
                ))
            })?;
        Ok(Self { client })
    }

    pub(crate) fn shared() -> Result<Arc<dyn StreamingHttpTransport>, HttpDispatchError> {
        Ok(Arc::new(Self::new()?))
    }
}

impl StreamingHttpTransport for ReqwestTransport {
    #[allow(clippy::excessive_nesting, reason = "native HTTP dispatch boundary")]
    fn dispatch(&self, request: HttpRequest) -> HttpDispatchFuture {
        let client = self.client.clone();
        Box::pin(async move {
            let mut builder = client
                .post(request.endpoint)
                .timeout(request.timeout)
                .body(request.body);
            for (name, value) in request.headers {
                builder = builder.header(name, value);
            }
            let response = builder.send().await.map_err(|error| {
                if error.is_connect() {
                    HttpDispatchError::not_dispatched(format!("connect failed: {error}"))
                } else {
                    HttpDispatchError::ambiguous(format!("request outcome unknown: {error}"))
                }
            })?;
            let status = response.status().as_u16();
            let content_length = response.content_length();
            let headers = ["content-type", "retry-after"]
                .into_iter()
                .filter_map(|name| {
                    response
                        .headers()
                        .get(name)
                        .and_then(|value| value.to_str().ok())
                        .map(|value| (name.to_owned(), value.to_owned()))
                })
                .collect();
            Ok(HttpResponse::new(
                status,
                content_length,
                headers,
                Box::new(ReqwestBody(response)),
            ))
        })
    }
}

struct ReqwestBody(reqwest::Response);

impl StreamingHttpBody for ReqwestBody {
    fn next_chunk(&mut self) -> HttpChunkFuture<'_> {
        Box::pin(async move {
            self.0
                .chunk()
                .await
                .map(|chunk| chunk.map(|bytes| bytes.to_vec()))
                .map_err(|error| error.to_string())
        })
    }
}

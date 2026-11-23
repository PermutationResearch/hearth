use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

/// One fully materialized HTTP request at the host transport seam.
///
/// Provider codecs never see host objects (`reqwest`, `Request`, `Response`,
/// or JavaScript values). Adapters receive only owned Rust data.
#[derive(Clone, Eq, PartialEq)]
pub struct HttpRequest {
    pub endpoint: String,
    pub timeout: Duration,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl std::fmt::Debug for HttpRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HttpRequest")
            .field("endpoint", &"[redacted]")
            .field("timeout", &self.timeout)
            .field(
                "headers",
                &self
                    .headers
                    .iter()
                    .map(|(name, _)| (name, "[redacted]"))
                    .collect::<Vec<_>>(),
            )
            .field("body", &"[redacted]")
            .finish()
    }
}

/// Whether a transport failure is known to have happened before dispatch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HttpDispatchBoundary {
    NotDispatched,
    Ambiguous,
}

/// Failure reported by a host HTTP adapter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HttpDispatchError {
    pub boundary: HttpDispatchBoundary,
    pub message: String,
}

impl HttpDispatchError {
    #[must_use]
    pub fn not_dispatched(message: impl Into<String>) -> Self {
        Self {
            boundary: HttpDispatchBoundary::NotDispatched,
            message: message.into(),
        }
    }

    #[must_use]
    pub fn ambiguous(message: impl Into<String>) -> Self {
        Self {
            boundary: HttpDispatchBoundary::Ambiguous,
            message: message.into(),
        }
    }
}

pub type HttpChunkFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Option<Vec<u8>>, String>> + Send + 'a>>;

/// Pull-based response body shared by native sockets and hosted Fetch.
pub trait StreamingHttpBody: Send {
    fn next_chunk(&mut self) -> HttpChunkFuture<'_>;
}

/// HTTP response metadata plus a bounded, pull-based byte stream.
pub struct HttpResponse {
    pub status: u16,
    pub content_length: Option<u64>,
    headers: Vec<(String, String)>,
    body: Box<dyn StreamingHttpBody>,
}

impl HttpResponse {
    #[must_use]
    pub fn new(
        status: u16,
        content_length: Option<u64>,
        headers: Vec<(String, String)>,
        body: Box<dyn StreamingHttpBody>,
    ) -> Self {
        Self {
            status,
            content_length,
            headers,
            body,
        }
    }

    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn next_chunk(&mut self) -> HttpChunkFuture<'_> {
        self.body.next_chunk()
    }
}

pub type HttpDispatchFuture =
    Pin<Box<dyn Future<Output = Result<HttpResponse, HttpDispatchError>> + Send + 'static>>;

/// Small seam implemented by each HTTP-owning host.
///
/// An adapter must classify only failures proven to precede dispatch as
/// `NotDispatched`. Any rejection after the host accepted the request is
/// `Ambiguous`, which preserves fail-closed reconciliation.
pub trait StreamingHttpTransport: Send + Sync + 'static {
    fn dispatch(&self, request: HttpRequest) -> HttpDispatchFuture;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct EmptyBody;

    impl StreamingHttpBody for EmptyBody {
        fn next_chunk(&mut self) -> HttpChunkFuture<'_> {
            Box::pin(async { Ok(None) })
        }
    }

    #[test]
    fn response_headers_are_case_insensitive() {
        let response = HttpResponse::new(
            200,
            None,
            vec![("Content-Type".into(), "text/event-stream".into())],
            Box::new(EmptyBody),
        );
        assert_eq!(response.header("content-type"), Some("text/event-stream"));
    }
}

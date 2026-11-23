use std::collections::VecDeque;
use std::future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hearth_agent_core::{AgentEventKind, EventSink};
use hearth_agent_provider_http::{
    GenericHttpConfig, GenericHttpModel, HttpChunkFuture, HttpCodec, HttpDispatchBoundary,
    HttpDispatchError, HttpDispatchFuture, HttpRequest, HttpResponse, HttpResponseMode,
    ProviderStreamEvent, StreamingHttpBody, StreamingHttpTransport,
};
use hearth_agent_transport::tower::Service;
use hearth_agent_transport::{
    BoundaryOutcome, ChatMessage, ChatResponse, ChatRole, ProviderAttempt, RecoveryCapability,
};

struct FixedTransport {
    request: Arc<Mutex<Option<HttpRequest>>>,
    outcome: Mutex<Option<Result<HttpResponse, HttpDispatchError>>>,
}

impl FixedTransport {
    fn response(response: HttpResponse) -> (Arc<Self>, Arc<Mutex<Option<HttpRequest>>>) {
        let request = Arc::new(Mutex::new(None));
        (
            Arc::new(Self {
                request: Arc::clone(&request),
                outcome: Mutex::new(Some(Ok(response))),
            }),
            request,
        )
    }

    fn error(error: HttpDispatchError) -> Arc<Self> {
        Arc::new(Self {
            request: Arc::new(Mutex::new(None)),
            outcome: Mutex::new(Some(Err(error))),
        })
    }
}

impl StreamingHttpTransport for FixedTransport {
    fn dispatch(&self, request: HttpRequest) -> HttpDispatchFuture {
        *self.request.lock().unwrap() = Some(request);
        let outcome = self.outcome.lock().unwrap().take().unwrap();
        Box::pin(future::ready(outcome))
    }
}

struct ChunksBody {
    chunks: VecDeque<Result<Vec<u8>, String>>,
    reads: Arc<AtomicUsize>,
}

impl StreamingHttpBody for ChunksBody {
    fn next_chunk(&mut self) -> HttpChunkFuture<'_> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Box::pin(future::ready(self.chunks.pop_front().transpose()))
    }
}

fn body(
    chunks: Vec<Result<&'static [u8], &'static str>>,
) -> (Box<dyn StreamingHttpBody>, Arc<AtomicUsize>) {
    let reads = Arc::new(AtomicUsize::new(0));
    let chunks = chunks
        .into_iter()
        .map(|chunk| chunk.map(<[u8]>::to_vec).map_err(str::to_owned))
        .collect();
    (
        Box::new(ChunksBody {
            chunks,
            reads: Arc::clone(&reads),
        }),
        reads,
    )
}

fn attempt() -> ProviderAttempt {
    let (events, _stream) = EventSink::channel("transport-conformance".into());
    ProviderAttempt {
        messages: vec![ChatMessage::text(ChatRole::User, "hello")],
        tools: Vec::new(),
        detached_call_ids: Vec::new(),
        tool_choice: hearth_agent_transport::ToolChoice::Auto,
        recovery_capability: RecoveryCapability::ReconcileOnly,
        idempotency_key: "session-a:7".into(),
        attempt: 1,
        max_attempts: 1,
        events,
        trace: hearth_agent_transport::TraceContext::none(),
    }
}

#[derive(Clone, Copy)]
struct BufferedCodec;

impl HttpCodec for BufferedCodec {
    fn encode(&self, _: &ProviderAttempt) -> Result<Vec<u8>, String> {
        Ok(br#"{"input":"hello"}"#.to_vec())
    }

    fn decode(&self, response: &[u8]) -> Result<ChatResponse, String> {
        Ok(ChatResponse {
            message: String::from_utf8(response.to_vec()).map_err(|error| error.to_string())?,
            tool_calls: Vec::new(),
            total_tokens: None,
            provider_usage: None,
            time_to_first_token_ms: None,
            reasoning: Vec::new(),
            usage: Default::default(),
            output_truncated: false,
            output_stop: None,
        })
    }
}

#[derive(Clone, Copy)]
struct SseCodec;

#[derive(Clone, Copy)]
struct RequiredSseCodec;

impl HttpCodec for RequiredSseCodec {
    fn encode(&self, attempt: &ProviderAttempt) -> Result<Vec<u8>, String> {
        SseCodec.encode(attempt)
    }
    fn decode(&self, response: &[u8]) -> Result<ChatResponse, String> {
        SseCodec.decode(response)
    }
    fn response_mode(&self) -> HttpResponseMode {
        HttpResponseMode::ServerSentEvents
    }
    fn require_sse(&self) -> bool {
        true
    }
    fn decode_sse(
        &self,
        event: Option<&str>,
        data: &str,
    ) -> Result<Vec<ProviderStreamEvent>, String> {
        SseCodec.decode_sse(event, data)
    }
}

#[tokio::test]
async fn streaming_only_route_accepts_event_stream_without_content_type() {
    let (response_body, _) = body(vec![Ok(b"data: hello\n\ndata: done\n\n")]);
    let response = HttpResponse::new(200, None, vec![], response_body);
    let (transport, _) = FixedTransport::response(response);
    let mut model =
        GenericHttpModel::with_transport(config(), RequiredSseCodec, transport).unwrap();
    assert_eq!(model.call(attempt()).await.unwrap().message, "hello");
}

impl HttpCodec for SseCodec {
    fn encode(&self, _: &ProviderAttempt) -> Result<Vec<u8>, String> {
        Ok(b"{}".to_vec())
    }

    fn decode(&self, _: &[u8]) -> Result<ChatResponse, String> {
        Err("buffered decode is not expected".into())
    }

    fn response_mode(&self) -> HttpResponseMode {
        HttpResponseMode::ServerSentEvents
    }

    fn decode_sse(&self, _: Option<&str>, data: &str) -> Result<Vec<ProviderStreamEvent>, String> {
        match data {
            "done" => Ok(vec![ProviderStreamEvent::Done]),
            text => Ok(vec![ProviderStreamEvent::TextDelta(text.to_owned())]),
        }
    }
}

fn config() -> GenericHttpConfig {
    GenericHttpConfig::new("https://provider.invalid/v1", Duration::from_secs(3))
}

#[test]
fn request_debug_never_contains_credentials_or_prompt() {
    let request = HttpRequest {
        endpoint: "https://example.test/?secret=token-value".into(),
        timeout: Duration::from_secs(1),
        headers: vec![("authorization".into(), "Bearer token-value".into())],
        body: b"private prompt".to_vec(),
    };
    let debug = format!("{request:?}");
    assert!(!debug.contains("token-value"));
    assert!(!debug.contains("private prompt"));
    assert!(debug.contains("[redacted]"));
}

#[tokio::test]
async fn generic_module_owns_request_mapping_across_host_adapters() {
    let (response_body, _) = body(vec![Ok(b"answer")]);
    let response = HttpResponse::new(200, Some(6), vec![], response_body);
    let (transport, observed) = FixedTransport::response(response);
    let config = config()
        .with_header("x-provider-version", "2026-08-20")
        .unwrap();
    let mut model = GenericHttpModel::with_transport(config, BufferedCodec, transport).unwrap();

    let response = model.call(attempt()).await.unwrap();

    assert_eq!(response.message, "answer");
    let request = observed.lock().unwrap().take().unwrap();
    assert_eq!(request.endpoint, "https://provider.invalid/v1");
    assert_eq!(request.timeout, Duration::from_secs(3));
    assert_eq!(request.body, br#"{"input":"hello"}"#);
    assert!(request
        .headers
        .contains(&("idempotency-key".into(), "session-a:7".into())));
    assert!(request
        .headers
        .contains(&("content-type".into(), "application/json".into())));
    assert!(request
        .headers
        .contains(&("x-provider-version".into(), "2026-08-20".into())));
}

#[tokio::test]
async fn adapter_boundary_classification_survives_the_seam() {
    for (dispatch, expected) in [
        (
            HttpDispatchBoundary::NotDispatched,
            BoundaryOutcome::NotDispatched,
        ),
        (HttpDispatchBoundary::Ambiguous, BoundaryOutcome::Ambiguous),
    ] {
        let error = match dispatch {
            HttpDispatchBoundary::NotDispatched => HttpDispatchError::not_dispatched("offline"),
            HttpDispatchBoundary::Ambiguous => HttpDispatchError::ambiguous("unknown"),
        };
        let transport = FixedTransport::error(error);
        let mut model =
            GenericHttpModel::with_transport(config(), BufferedCodec, transport).unwrap();

        assert_eq!(model.call(attempt()).await.unwrap_err().boundary, expected);
    }
}

#[tokio::test]
async fn finish_marker_stops_host_stream_without_waiting_for_eof() {
    let (response_body, reads) = body(vec![
        Ok(b"data: hello\n\ndata: done\n\n"),
        Err("must not read after finish"),
    ]);
    let response = HttpResponse::new(
        200,
        None,
        vec![("content-type".into(), "text/event-stream".into())],
        response_body,
    );
    let (transport, _) = FixedTransport::response(response);
    let mut model = GenericHttpModel::with_transport(config(), SseCodec, transport).unwrap();
    let (events, mut stream) = EventSink::channel("transport-stream".into());
    let mut observed = attempt();
    observed.events = events;

    let response = model.call(observed).await.unwrap();

    assert_eq!(response.message, "hello");
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    let encoded = stream.recv().await.unwrap();
    assert_eq!(encoded.kind, AgentEventKind::ModelRequestEncoded);
    let delta = stream.recv().await.unwrap();
    assert_eq!(delta.kind, AgentEventKind::AssistantDelta);
}

#[tokio::test]
async fn body_failure_after_acceptance_is_ambiguous() {
    let (response_body, _) = body(vec![Err("host stream failed")]);
    let response = HttpResponse::new(200, None, vec![], response_body);
    let (transport, _) = FixedTransport::response(response);
    let mut model = GenericHttpModel::with_transport(config(), BufferedCodec, transport).unwrap();

    let error = model.call(attempt()).await.unwrap_err();

    assert_eq!(error.boundary, BoundaryOutcome::Ambiguous);
    assert!(
        error.message.contains("host stream failed"),
        "{}",
        error.message
    );
}

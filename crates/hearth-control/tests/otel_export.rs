//! Traces leave over OTLP/HTTP (docs/plans/otel-tracing.md): with only the
//! standard variables set, `otel::init_from` exports spans as protobuf to
//! the collector they name, and sends what is buffered at shutdown. A test
//! binary of its own: it installs the process's tracing.
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Uri};
use axum::routing::post;
use hearth_control::otel;

type Received = Arc<Mutex<Vec<(String, String, Bytes)>>>;

async fn collect(
    State(received): State<Received>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> &'static str {
    let kind = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    received
        .lock()
        .unwrap()
        .push((uri.path().to_owned(), kind, body));
    ""
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spans_are_posted_as_protobuf_to_the_named_collector() {
    assert!(
        otel::init_from(|_| None).unwrap().is_none(),
        "nothing named, nothing exported"
    );
    assert!(!otel::enabled());

    let received = Received::default();
    let collector = Router::new()
        .route("/v1/traces", post(collect))
        .with_state(received.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, collector).await });

    let endpoint = format!("http://{address}/");
    let telemetry = otel::init_from(|name| match name {
        "OTEL_EXPORTER_OTLP_ENDPOINT" => Some(endpoint.clone()),
        "OTEL_SERVICE_NAME" => Some("hearth-export-probe".into()),
        _ => None,
    })
    .unwrap()
    .expect("an endpoint turns export on");
    assert!(otel::enabled());
    tracing::info_span!("probe.exported").in_scope(|| {});
    telemetry.shutdown().await;

    let received = received.lock().unwrap();
    assert_eq!(received.len(), 1, "one batch, sent at shutdown");
    let (path, kind, body) = &received[0];
    assert_eq!(path, "/v1/traces");
    assert_eq!(kind, "application/x-protobuf");
    let contains = |needle: &str| body.windows(needle.len()).any(|w| w == needle.as_bytes());
    for needle in ["probe.exported", "hearth-export-probe", otel::SCOPE] {
        assert!(contains(needle), "{needle} is in the exported batch");
    }
}

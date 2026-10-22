//! Traces of what the control plane does, exported as OTLP over HTTP to any
//! collector or backend (docs/plans/otel-tracing.md). Off unless the
//! standard `OTEL_*` variables ask for it. Then each HTTP request, agent
//! run, model call, tool call, background tick and database query is a span,
//! so a slow request shows where its time went and how many queries it made.

pub mod pg;

use std::sync::atomic::{AtomicBool, Ordering};

use axum::extract::{MatchedPath, Request};
use axum::middleware::Next;
use axum::response::Response;
use opentelemetry::propagation::{Extractor, TextMapPropagator};
use opentelemetry::trace::TracerProvider as _;
use opentelemetry::{Key, KeyValue, Value, global};
use opentelemetry_otlp::{Protocol, WithExportConfig};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::SdkTracerProvider;
use tracing::Instrument;
use tracing_opentelemetry::OpenTelemetrySpanExt;
use tracing_subscriber::layer::SubscriberExt;

use crate::{Error, Result};

/// The instrumentation scope and the default `service.name`.
pub const SCOPE: &str = "hearth-control";

static ON: AtomicBool = AtomicBool::new(false);

/// Whether spans are recorded: [`install`] ran in this process.
pub fn enabled() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Where spans go, from the standard variables.
#[derive(Debug, PartialEq, Eq)]
pub struct Export {
    /// The whole URL spans are posted to (`…/v1/traces`).
    pub endpoint: String,
    pub protocol: Protocol,
}

/// What `var` (the standard OpenTelemetry variables) asks for: no export,
/// or OTLP over HTTP. Export starts when an OTLP endpoint is named, or when
/// `OTEL_TRACES_EXPORTER=otlp` asks for the default one
/// (`http://localhost:4318`). `OTEL_SDK_DISABLED=true` and
/// `OTEL_TRACES_EXPORTER=none` turn it off. The protocol defaults to
/// `http/protobuf`; gRPC is refused rather than sent to a port that cannot
/// read it.
pub fn export_from(var: impl Fn(&str) -> Option<String>) -> Result<Option<Export>> {
    let var = |name: &str| {
        var(name)
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    };
    if var("OTEL_SDK_DISABLED").is_some_and(|v| v.eq_ignore_ascii_case("true")) {
        return Ok(None);
    }
    let exporter = var("OTEL_TRACES_EXPORTER");
    match exporter.as_deref() {
        Some("none") => return Ok(None),
        None | Some("otlp") => {}
        Some(other) => {
            return Err(Error::Invalid(format!(
                "OTEL_TRACES_EXPORTER={other}: Hearth exports otlp or none"
            )));
        }
    }
    let endpoint = match (
        var("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT"),
        var("OTEL_EXPORTER_OTLP_ENDPOINT"),
    ) {
        (Some(url), _) => url,
        (None, Some(base)) => format!("{}/v1/traces", base.trim_end_matches('/')),
        (None, None) if exporter.is_some() => "http://localhost:4318/v1/traces".into(),
        (None, None) => return Ok(None),
    };
    let protocol = match var("OTEL_EXPORTER_OTLP_TRACES_PROTOCOL")
        .or_else(|| var("OTEL_EXPORTER_OTLP_PROTOCOL"))
        .as_deref()
    {
        None | Some("http/protobuf") => Protocol::HttpBinary,
        Some("http/json") => Protocol::HttpJson,
        Some(other) => {
            return Err(Error::Invalid(format!(
                "OTEL_EXPORTER_OTLP_PROTOCOL={other}: Hearth exports http/protobuf or http/json"
            )));
        }
    };
    Ok(Some(Export { endpoint, protocol }))
}

/// Spans being exported. [`Telemetry::shutdown`] sends what is buffered.
pub struct Telemetry {
    provider: SdkTracerProvider,
}

impl Telemetry {
    /// Send what is buffered and stop. The exporter sends from its own
    /// thread and blocks while it does, so this waits off the runtime.
    pub async fn shutdown(self) {
        let provider = self.provider;
        match tokio::task::spawn_blocking(move || provider.shutdown()).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => eprintln!("hearth-control: sending the last traces: {e}"),
            Err(e) => eprintln!("hearth-control: sending the last traces: {e}"),
        }
    }
}

/// [`init_from`] the process environment.
pub fn init() -> Result<Option<Telemetry>> {
    init_from(|name| std::env::var(name).ok())
}

/// Start exporting when `var` asks for it ([`export_from`]). Headers,
/// timeout and compression come from the `OTEL_EXPORTER_OTLP_*` variables,
/// sampling from `OTEL_TRACES_SAMPLER`, extra resource attributes from
/// `OTEL_RESOURCE_ATTRIBUTES`, all read by the SDK itself.
pub fn init_from(var: impl Fn(&str) -> Option<String>) -> Result<Option<Telemetry>> {
    let Some(export) = export_from(&var)? else {
        return Ok(None);
    };
    // The exporter posts with reqwest over rustls, which has no provider of
    // its own (tls.rs).
    crate::tls::install_provider();
    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_protocol(export.protocol)
        .with_endpoint(export.endpoint)
        .build()
        .map_err(|e| Error::Invalid(format!("OTLP exporter: {e}")))?;
    let detected = Resource::builder().build();
    let mut resource =
        Resource::builder().with_attribute(KeyValue::new("service.version", crate::BUILD));
    match var("OTEL_SERVICE_NAME").filter(|name| !name.trim().is_empty()) {
        Some(name) => resource = resource.with_service_name(name),
        // The SDK's fallback when neither variable names the service.
        None if detected
            .get(&Key::new("service.name"))
            .is_none_or(|name| name.as_str().starts_with("unknown_service")) =>
        {
            resource = resource.with_service_name(SCOPE)
        }
        None => {}
    }
    let provider = SdkTracerProvider::builder()
        .with_batch_exporter(exporter)
        .with_resource(resource.build())
        .build();
    install(provider.clone())?;
    Ok(Some(Telemetry { provider }))
}

/// Record spans through `provider`: this crate's `tracing` spans and the
/// database spans of pools made from now on ([`pg`]). Once per process.
pub fn install(provider: SdkTracerProvider) -> Result<()> {
    let layer = tracing_opentelemetry::layer()
        .with_tracer(provider.tracer(SCOPE))
        // Tokio moves tasks between threads; a thread says nothing here.
        .with_threads(false);
    tracing::subscriber::set_global_default(tracing_subscriber::registry().with(layer))
        .map_err(|e| Error::Internal(format!("tracing: {e}")))?;
    global::set_tracer_provider(provider);
    ON.store(true, Ordering::Relaxed);
    Ok(())
}

/// The span of one tick of a background loop, a trace of its own.
pub fn tick(name: &'static str) -> tracing::Span {
    tracing::info_span!(
        parent: None,
        "hearth.tick",
        otel.name = %format!("tick {name}"),
        hearth.loop = name,
    )
}

/// One span per HTTP request, named by its route (`GET
/// /api/v1/threads/{id}`), with its status; a child of the caller's trace
/// when it sent a W3C `traceparent`. The path itself is not recorded: some
/// carry one-time codes.
pub async fn http_span(request: Request, next: Next) -> Response {
    let method = request.method().as_str().to_owned();
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|path| path.as_str().to_owned());
    let name = match &route {
        Some(route) => format!("{method} {route}"),
        None => method.clone(),
    };
    let span = tracing::info_span!(
        "http.server",
        otel.name = %name,
        otel.kind = "server",
        otel.status_code = tracing::field::Empty,
        http.request.method = %method,
        http.route = tracing::field::Empty,
        http.response.status_code = tracing::field::Empty,
    );
    if span.is_disabled() {
        return next.run(request).await;
    }
    if let Some(route) = &route {
        span.record("http.route", route.as_str());
    }
    let caller = TraceContextPropagator::new().extract(&Headers(request.headers()));
    // Fails only for a disabled span, ruled out above.
    let _ = span.set_parent(caller);
    let response = next.run(request).instrument(span.clone()).await;
    span.record("http.response.status_code", response.status().as_u16());
    if response.status().is_server_error() {
        span.record("otel.status_code", "ERROR");
    }
    response
}

struct Headers<'a>(&'a axum::http::HeaderMap);

impl Extractor for Headers<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(|value| value.to_str().ok())
    }

    fn keys(&self) -> Vec<&str> {
        self.0.keys().map(|name| name.as_str()).collect()
    }
}

/// Set `key` to a list of strings, which `tracing` fields cannot hold
/// (`gen_ai.response.finish_reasons`).
pub fn record_strings(span: &tracing::Span, key: &'static str, values: &[&str]) {
    let values: Vec<opentelemetry::StringValue> =
        values.iter().map(|v| v.to_string().into()).collect();
    span.set_attribute(key, Value::Array(values.into()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn export(vars: &[(&str, &str)]) -> Result<Option<Export>> {
        let vars: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        export_from(|name| vars.get(name).cloned())
    }

    fn http(endpoint: &str, protocol: Protocol) -> Option<Export> {
        Some(Export {
            endpoint: endpoint.into(),
            protocol,
        })
    }

    #[test]
    fn nothing_is_exported_unless_asked() {
        assert_eq!(export(&[]).unwrap(), None);
        assert_eq!(
            export(&[
                ("OTEL_SERVICE_NAME", "hearth"),
                ("OTEL_EXPORTER_OTLP_ENDPOINT", " ")
            ])
            .unwrap(),
            None
        );
    }

    #[test]
    fn the_generic_endpoint_gets_the_traces_path_and_the_signal_one_is_used_whole() {
        assert_eq!(
            export(&[("OTEL_EXPORTER_OTLP_ENDPOINT", "http://collector:4318/")]).unwrap(),
            http("http://collector:4318/v1/traces", Protocol::HttpBinary)
        );
        assert_eq!(
            export(&[
                ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://collector:4318"),
                (
                    "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
                    "https://tempo/otlp/traces"
                ),
            ])
            .unwrap(),
            http("https://tempo/otlp/traces", Protocol::HttpBinary)
        );
        assert_eq!(
            export(&[("OTEL_TRACES_EXPORTER", "otlp")]).unwrap(),
            http("http://localhost:4318/v1/traces", Protocol::HttpBinary)
        );
    }

    #[test]
    fn json_is_spoken_on_request_and_grpc_is_refused() {
        assert_eq!(
            export(&[
                ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://c:4318"),
                ("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json"),
            ])
            .unwrap(),
            http("http://c:4318/v1/traces", Protocol::HttpJson)
        );
        let refused = export(&[
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://c:4317"),
            ("OTEL_EXPORTER_OTLP_TRACES_PROTOCOL", "grpc"),
        ])
        .unwrap_err();
        assert!(refused.to_string().contains("grpc"), "{refused}");
    }

    #[test]
    fn disabling_wins_over_an_endpoint() {
        for off in [
            ("OTEL_SDK_DISABLED", "TRUE"),
            ("OTEL_TRACES_EXPORTER", "none"),
        ] {
            assert_eq!(
                export(&[("OTEL_EXPORTER_OTLP_ENDPOINT", "http://c:4318"), off]).unwrap(),
                None,
                "{off:?}"
            );
        }
        assert!(export(&[("OTEL_TRACES_EXPORTER", "zipkin")]).is_err());
    }
}

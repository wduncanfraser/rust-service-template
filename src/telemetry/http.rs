//! The server span and duration metric for each request.

use std::sync::LazyLock;
use std::time::Instant;

use axum::extract::{MatchedPath, Request, State};
use axum::http::HeaderMap;
use axum::middleware::Next;
use axum::response::Response;
use opentelemetry::KeyValue;
use opentelemetry::metrics::{Histogram, Meter};
use opentelemetry::propagation::{Extractor, Injector, TextMapCompositePropagator, TextMapPropagator};
use opentelemetry::trace::TraceContextExt as _;
use opentelemetry_sdk::propagation::{BaggagePropagator, TraceContextPropagator};
use tracing::Instrument as _;
use tracing::field::Empty;
use tracing_opentelemetry::OpenTelemetrySpanExt as _;

/// `http.server.request.duration`, recorded by [`trace`].
#[derive(Debug, Clone)]
pub struct RequestMetrics {
    duration: Histogram<f64>,
}

impl RequestMetrics {
    #[must_use]
    pub fn new(meter: &Meter) -> Self {
        Self {
            duration: super::metrics::duration_histogram(
                meter,
                "http.server.request.duration",
                "Duration of HTTP server requests.",
            ),
        }
    }
}

/// W3C Trace Context and Baggage: the OpenTelemetry defaults.
static PROPAGATOR: LazyLock<TextMapCompositePropagator> = LazyLock::new(|| {
    TextMapCompositePropagator::new(vec![
        Box::new(TraceContextPropagator::new()),
        Box::new(BaggagePropagator::new()),
    ])
});

/// Puts the current span's trace context into `injector`, for a request to one of the service's own dependencies
/// (OpenFGA), so its spans can join the trace. Third parties, such as Discord, get no trace context.
pub fn inject_current_context(injector: &mut dyn Injector) {
    PROPAGATOR.inject_context(&tracing::Span::current().context(), injector);
}

/// The route template a request matched, such as `/api/v1/todo-lists/{list-id}`. [`record_route`] puts it in
/// the response's extensions for [`trace`].
#[derive(Debug, Clone)]
struct MatchedRoute(String);

/// Opens the request's server span, continuing the caller's trace if the request carries a `traceparent`, and
/// records `http.server.request.duration` once the response is ready.
///
/// The span is named `<method> <route>` (`GET /api/v1/todo-lists/{list-id}`) once a route matched, else just the
/// method. Unmatched requests get no route label, so unknown paths can't inflate the metric's cardinality.
/// Every log line written during the request carries the span's `request_id` and `trace_id` fields.
pub async fn trace(State(metrics): State<RequestMetrics>, request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let span = tracing::info_span!(
        "HTTP request",
        otel.name = %method,
        otel.kind = "server",
        otel.status_code = Empty,
        http.request.method = %method,
        url.path = request.uri().path(),
        http.route = Empty,
        http.response.status_code = Empty,
        request_id = Empty,
        trace_id = Empty,
    );
    let parent = PROPAGATOR.extract(&HeaderExtractor(request.headers()));
    // Fails only when no OpenTelemetry layer is installed, and then there's no trace to continue.
    let _ = span.set_parent(parent);
    let span_context = span.context().span().span_context().clone();
    if span_context.is_valid() {
        span.record("trace_id", span_context.trace_id().to_string());
    }

    let start = Instant::now();
    let response = next.run(request).instrument(span.clone()).await;
    let duration = start.elapsed().as_secs_f64();

    let status = response.status();
    span.record("http.response.status_code", status.as_u16());
    if status.is_server_error() {
        span.record("otel.status_code", "ERROR");
    }
    let route = response.extensions().get::<MatchedRoute>().map(|route| route.0.clone());
    let mut attributes = vec![
        KeyValue::new("http.request.method", method.to_string()),
        KeyValue::new("http.response.status_code", i64::from(status.as_u16())),
    ];
    if let Some(route) = route {
        // The OpenTelemetry span has started by now, and tracing-opentelemetry applies `otel.name` only before
        // that, so rename the span itself.
        span.context().span().update_name(format!("{method} {route}"));
        span.record("http.route", route.as_str());
        attributes.push(KeyValue::new("http.route", route));
    }
    metrics.duration.record(duration, &attributes);
    response
}

/// Hands the matched route template to [`trace`]. Install it with `Router::route_layer`, so it runs only for
/// requests that matched a route.
pub async fn record_route(path: MatchedPath, request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response.extensions_mut().insert(MatchedRoute(path.as_str().to_owned()));
    response
}

struct HeaderExtractor<'a>(&'a HeaderMap);

impl Extractor for HeaderExtractor<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(|value| value.to_str().ok())
    }

    fn keys(&self) -> Vec<&str> {
        self.0.keys().map(axum::http::HeaderName::as_str).collect()
    }
}

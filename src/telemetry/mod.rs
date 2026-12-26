//! Logs, traces and metrics.
//!
//! - **Logs:** JSON on stdout through `tracing`. Every line written during a request lists its spans (`spans`),
//!   starting with the request's server span, which carries `request_id` and `trace_id`.
//! - **Traces:** `tracing` spans become OpenTelemetry spans ([`tracing_opentelemetry`]): one server span per
//!   request ([`http::trace`]), and client spans for Postgres, Redis, OpenFGA and the OAuth provider. The
//!   exporter is configured by the standard `OTEL_*` environment variables, and **export is off by default**:
//!   spans and trace ids exist, but go nowhere until `OTEL_TRACES_EXPORTER=otlp`.
//! - **Log level:** `LOG_LEVEL` at startup; `/logging` on the management port changes it ([`LogLevel`]).
//! - **Metrics:** OpenTelemetry instruments, scraped in Prometheus format on `/metrics` ([`routes`]) by default,
//!   or pushed over OTLP (`OTEL_METRICS_EXPORTER`, see [`Exporters`]). Process and Tokio runtime metrics come
//!   from `opentelemetry-instrumentation-process` and `-tokio`.
//!
//! This service's own instrumentation gets its meter passed in ([`Metrics`]) and only creates `tracing` spans, so
//! tests can substitute in-memory providers. [`init`] also installs the meter provider globally, because the
//! process and Tokio instrumentation read the global one.

pub mod http;
mod log_level;
mod metrics;
mod routes;
mod span_metrics;

use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::{MetricExporter, SpanExporter, WithExportConfig as _};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::trace::SdkTracerProvider;
use tracing::Level;
use tracing_subscriber::Layer;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

pub use log_level::{LogLevel, LogLevelError, routes as log_level_routes};
pub use metrics::{Exporters, Metrics};
pub use routes::{Monitoring, routes};
pub use span_metrics::SpanMetricsLayer;

/// `service.name` unless `OTEL_SERVICE_NAME` or `OTEL_RESOURCE_ATTRIBUTES` sets one.
pub const DEFAULT_SERVICE_NAME: &str = "rust-service-template";
/// The instrumentation scope of this service's spans and metrics.
const INSTRUMENTATION_SCOPE: &str = "rust-service-template";

/// Telemetry couldn't be set up.
#[derive(Debug, thiserror::Error)]
pub enum TelemetryError {
    #[error("unsupported OTEL_TRACES_EXPORTER={0:?}: use none or otlp")]
    Exporter(String),
    #[error("unsupported OTEL_METRICS_EXPORTER entry {0:?}: use prometheus, otlp or none")]
    MetricsExporter(String),
    #[error("build an OTLP exporter")]
    Otlp(#[from] opentelemetry_otlp::ExporterBuildError),
    #[error("build the Prometheus exporter")]
    Prometheus(#[from] opentelemetry_sdk::error::OTelSdkError),
    #[error("start process metrics")]
    ProcessMetrics(#[from] opentelemetry_instrumentation_process::InitError),
    #[error("install the logging subscriber")]
    Subscriber(#[from] tracing_subscriber::util::TryInitError),
}

/// What [`init`] set up. Call [`Telemetry::shutdown`] before exiting, to flush buffered spans and metrics.
#[derive(Debug)]
pub struct Telemetry {
    tracer_provider: SdkTracerProvider,
    /// The meter, and the `/metrics` registry.
    pub metrics: Metrics,
    /// The log filter, which `/logging` changes.
    pub log_level: LogLevel,
}

impl Telemetry {
    /// Exports any spans and metrics still buffered. Blocks until the exporters are done.
    pub fn shutdown(self) {
        if let Err(error) = self.tracer_provider.shutdown() {
            eprintln!("tracer shutdown failed: {error}");
        }
        if let Err(error) = self.metrics.provider().shutdown() {
            eprintln!("meter shutdown failed: {error}");
        }
    }
}

/// Installs the process-wide logging subscriber (JSON, filtered by `log_level`, with OpenTelemetry spans and span
/// metrics), and the meter provider, with process and Tokio runtime metrics. Call it inside the Tokio runtime.
///
/// # Errors
///
/// Fails if `OTEL_TRACES_EXPORTER` or `OTEL_METRICS_EXPORTER` names an unsupported exporter, an exporter can't be
/// built, process metrics can't start, or a subscriber is already installed.
pub fn init(log_level: &str) -> Result<Telemetry, TelemetryError> {
    let resource = resource();
    let tracer_provider = tracer_provider(resource.clone())?;
    let exporters = Exporters::parse(std::env::var("OTEL_METRICS_EXPORTER").ok().as_deref())?;
    let metrics = Metrics::new(exporters, resource)?;

    let tracer = tracer_provider.tracer(INSTRUMENTATION_SCOPE);
    let (log_level, log_filter) = LogLevel::new(log_level);
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .json()
                .with_current_span(false)
                .with_span_list(true)
                .with_filter(log_filter),
        )
        .with(
            tracing_opentelemetry::layer()
                .with_tracer(tracer)
                .with_filter(span_filter()),
        )
        .with(SpanMetricsLayer::new(metrics.meter()))
        .try_init()?;

    // The process and Tokio instrumentation use the global meter provider.
    opentelemetry::global::set_meter_provider(metrics.provider().clone());
    opentelemetry_instrumentation_process::init()?;
    opentelemetry_instrumentation_tokio::observe_current_runtime();
    Ok(Telemetry {
        tracer_provider,
        metrics,
        log_level,
    })
}

/// Which spans become OpenTelemetry spans: this service's own, plus any warning-level span from a dependency.
/// Libraries such as hyper and h2 open debug and trace spans for every connection and frame.
#[must_use]
pub fn span_filter() -> Targets {
    Targets::new()
        .with_target(env!("CARGO_CRATE_NAME"), Level::INFO)
        .with_default(Level::WARN)
}

/// Whether the OTLP exporter for `signal` (`TRACES` or `METRICS`) uses gRPC: `OTEL_EXPORTER_OTLP_<signal>_PROTOCOL`
/// or `OTEL_EXPORTER_OTLP_PROTOCOL` is `grpc`. The default is `http/protobuf`.
fn otlp_grpc(signal: &str) -> bool {
    std::env::var(format!("OTEL_EXPORTER_OTLP_{signal}_PROTOCOL"))
        .or_else(|_| std::env::var("OTEL_EXPORTER_OTLP_PROTOCOL"))
        .is_ok_and(|protocol| protocol == "grpc")
}

/// The OTLP metric exporter. Endpoint, headers and timeout come from `OTEL_EXPORTER_OTLP_*`.
fn otlp_metric_exporter() -> Result<MetricExporter, TelemetryError> {
    Ok(if otlp_grpc("METRICS") {
        MetricExporter::builder()
            .with_tonic()
            .with_protocol(opentelemetry_otlp::Protocol::Grpc)
            .build()?
    } else {
        MetricExporter::builder().with_http().build()?
    })
}

/// A tracer provider whose exporter follows `OTEL_TRACES_EXPORTER` (`none` by default, or `otlp`). The OTLP
/// exporter takes its endpoint, headers and timeout from `OTEL_EXPORTER_OTLP_*`, and its protocol from
/// [`otlp_grpc`]. The sampler follows `OTEL_TRACES_SAMPLER`.
fn tracer_provider(resource: Resource) -> Result<SdkTracerProvider, TelemetryError> {
    let builder = SdkTracerProvider::builder().with_resource(resource);
    let exporter = std::env::var("OTEL_TRACES_EXPORTER").unwrap_or_else(|_| "none".to_owned());
    let builder = match exporter.as_str() {
        "none" | "" => builder,
        "otlp" => {
            let exporter = if otlp_grpc("TRACES") {
                SpanExporter::builder()
                    .with_tonic()
                    .with_protocol(opentelemetry_otlp::Protocol::Grpc)
                    .build()?
            } else {
                SpanExporter::builder().with_http().build()?
            };
            builder.with_batch_exporter(exporter)
        }
        other => return Err(TelemetryError::Exporter(other.to_owned())),
    };
    Ok(builder.build())
}

/// The resource from `OTEL_SERVICE_NAME` and `OTEL_RESOURCE_ATTRIBUTES`, with [`DEFAULT_SERVICE_NAME`] when
/// neither names the service.
fn resource() -> Resource {
    let detected = Resource::builder().build();
    let named = detected
        .get(&opentelemetry::Key::from_static_str("service.name"))
        .is_some_and(|name| !name.as_str().starts_with("unknown_service"));
    if named {
        detected
    } else {
        Resource::builder().with_service_name(DEFAULT_SERVICE_NAME).build()
    }
}

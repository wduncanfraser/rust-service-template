//! The meter provider, and the `/metrics` scrape.

use opentelemetry::metrics::{Histogram, Meter, MeterProvider as _};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::metrics::SdkMeterProvider;
use prometheus::{Encoder as _, TextEncoder};

use super::{INSTRUMENTATION_SCOPE, TelemetryError};

/// Histogram buckets in seconds, as OpenTelemetry recommends for `http.server.request.duration`.
const DURATION_BUCKETS: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1.0, 2.5, 5.0, 7.5, 10.0,
];

/// Where metrics go, from `OTEL_METRICS_EXPORTER`: a comma-separated list of `prometheus` (the default: scraped on
/// `/metrics`), `otlp` (pushed every 60 s, or `OTEL_METRIC_EXPORT_INTERVAL` ms) and `none`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Exporters {
    pub prometheus: bool,
    pub otlp: bool,
}

impl Exporters {
    /// Parses `OTEL_METRICS_EXPORTER`; unset or empty means `prometheus`.
    ///
    /// # Errors
    ///
    /// Names an unsupported exporter.
    pub fn parse(value: Option<&str>) -> Result<Self, TelemetryError> {
        let value = value.map(str::trim).filter(|v| !v.is_empty()).unwrap_or("prometheus");
        let mut exporters = Self::default();
        for name in value.split(',').map(str::trim) {
            match name {
                "prometheus" => exporters.prometheus = true,
                "otlp" => exporters.otlp = true,
                "none" => {}
                other => return Err(TelemetryError::MetricsExporter(other.to_owned())),
            }
        }
        Ok(exporters)
    }
}

/// A meter for this service's instruments, and the Prometheus registry `/metrics` renders. Cloning shares both.
///
/// Holds the meter provider: the provider shuts down, and its instruments stop recording, when the last clone is
/// dropped.
#[derive(Debug, Clone)]
pub struct Metrics {
    provider: SdkMeterProvider,
    meter: Meter,
    registry: Option<prometheus::Registry>,
}

impl Metrics {
    /// A provider with the given exporters.
    pub(super) fn new(exporters: Exporters, resource: Resource) -> Result<Self, TelemetryError> {
        let mut builder = SdkMeterProvider::builder().with_resource(resource);
        let mut registry = None;
        if exporters.prometheus {
            let prometheus = prometheus::Registry::new();
            builder = builder.with_reader(
                opentelemetry_prometheus::exporter()
                    .with_registry(prometheus.clone())
                    .build()?,
            );
            registry = Some(prometheus);
        }
        if exporters.otlp {
            builder = builder.with_periodic_exporter(super::otlp_metric_exporter()?);
        }
        let provider = builder.build();
        let meter = provider.meter(INSTRUMENTATION_SCOPE);
        Ok(Self {
            provider,
            meter,
            registry,
        })
    }

    /// Metrics scraped from `/metrics` only, not installed globally. For tests.
    ///
    /// # Panics
    ///
    /// Never: the Prometheus exporter has nothing to fail on.
    #[must_use]
    pub fn prometheus_only() -> Self {
        Self::new(
            Exporters {
                prometheus: true,
                otlp: false,
            },
            Resource::builder_empty().build(),
        )
        .expect("the Prometheus exporter builds")
    }

    /// The meter this service's instruments are created from.
    #[must_use]
    pub fn meter(&self) -> &Meter {
        &self.meter
    }

    pub(super) fn provider(&self) -> &SdkMeterProvider {
        &self.provider
    }

    /// Every metric in Prometheus text format, or `None` when `prometheus` isn't an exporter.
    #[must_use]
    pub fn render(&self) -> Option<String> {
        let registry = self.registry.as_ref()?;
        let mut buffer = Vec::new();
        if let Err(error) = TextEncoder::new().encode(&registry.gather(), &mut buffer) {
            tracing::error!(error = %error, "encode metrics failed");
        }
        Some(String::from_utf8_lossy(&buffer).into_owned())
    }
}

/// A duration histogram in seconds, with this service's buckets.
pub(super) fn duration_histogram(meter: &Meter, name: &'static str, description: &'static str) -> Histogram<f64> {
    meter
        .f64_histogram(name)
        .with_unit("s")
        .with_description(description)
        .with_boundaries(DURATION_BUCKETS.to_vec())
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exporters_default_to_prometheus() {
        assert_eq!(
            Exporters::parse(None).ok(),
            Some(Exporters {
                prometheus: true,
                otlp: false
            })
        );
        assert_eq!(
            Exporters::parse(Some("otlp, prometheus")).ok(),
            Some(Exporters {
                prometheus: true,
                otlp: true
            })
        );
        assert_eq!(Exporters::parse(Some("none")).ok(), Some(Exporters::default()));
        assert!(Exporters::parse(Some("statsd")).is_err());
    }
}

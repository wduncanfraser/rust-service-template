//! Turns database client spans into duration metrics, so each operation is instrumented once.

use std::time::Instant;

use opentelemetry::KeyValue;
use opentelemetry::metrics::{Histogram, Meter};
use tracing::Subscriber;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;

/// Records `db.client.operation.duration` for every span with a `db.system.name` field, with the span's
/// `db.system.name`, `db.operation.name` and `db.collection.name`. The duration runs from the span's creation to
/// its close.
#[derive(Debug, Clone)]
pub struct SpanMetricsLayer {
    duration: Histogram<f64>,
}

impl SpanMetricsLayer {
    #[must_use]
    pub fn new(meter: &Meter) -> Self {
        Self {
            duration: super::metrics::duration_histogram(
                meter,
                "db.client.operation.duration",
                "Duration of database client operations (Postgres and Valkey).",
            ),
        }
    }
}

#[derive(Default)]
struct DbFields {
    attributes: Vec<KeyValue>,
    is_db: bool,
}

impl Visit for DbFields {
    fn record_str(&mut self, field: &Field, value: &str) {
        let name = field.name();
        if matches!(name, "db.system.name" | "db.operation.name" | "db.collection.name") {
            self.is_db |= name == "db.system.name";
            self.attributes.push(KeyValue::new(name, value.to_owned()));
        }
    }

    fn record_debug(&mut self, _: &Field, _: &dyn std::fmt::Debug) {}
}

struct DbSpan {
    attributes: Vec<KeyValue>,
    start: Instant,
}

impl<S> Layer<S> for SpanMetricsLayer
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(&self, attributes: &Attributes<'_>, id: &Id, cx: Context<'_, S>) {
        let mut fields = DbFields::default();
        attributes.record(&mut fields);
        if let (true, Some(span)) = (fields.is_db, cx.span(id)) {
            span.extensions_mut().insert(DbSpan {
                attributes: fields.attributes,
                start: Instant::now(),
            });
        }
    }

    fn on_close(&self, id: Id, cx: Context<'_, S>) {
        let Some(span) = cx.span(&id) else {
            return;
        };
        if let Some(db) = span.extensions().get::<DbSpan>() {
            self.duration.record(db.start.elapsed().as_secs_f64(), &db.attributes);
        }
    }
}

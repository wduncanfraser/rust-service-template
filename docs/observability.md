# Observability

- **Logs** are JSON on stdout. Every line written during a request lists its spans under `spans`, starting with the
  request's server span, which carries `request_id` and `trace_id`; each request ends with an access-log line.
- **Traces.** Each request gets a server span named by route (`GET /api/v1/todo-lists/{list-id}`), continuing the
  caller's trace if the request has a `traceparent` header. Under it are client spans for Postgres (one per repository
  function, e.g. `SELECT todo_list`), Redis (`GET`, `SET`, ...), OpenFGA (`openfga.check`, `openfga.listObjects`,
  ...) and the OAuth provider. Instrumentation only creates `tracing` spans (`#[tracing::instrument]` on repository
  and session-store functions); `telemetry::init` turns them into OpenTelemetry spans. Only this crate's spans are
  exported, not the debug spans of libraries such as hyper.
- **Metrics** are OpenTelemetry instruments named by the semantic conventions: HTTP request duration, database
  operation duration (derived from the Postgres and Redis spans), Postgres pool connections, and process (Linux
  only) and Tokio runtime metrics. They're served in Prometheus format at `/metrics` by default;
  `OTEL_METRICS_EXPORTER=otlp` pushes them to the OTLP endpoint instead (every 60 s, `OTEL_METRIC_EXPORT_INTERVAL`),
  and `prometheus,otlp` does both.
- **Health.** `/health/ready` pings Postgres and Redis, and asks OpenFGA for the store's model (2 s timeout each): 200
  with `{"status":"up","details":{"postgres":{"status":"up"},"redis":{"status":"up"},"openfga":{"status":"up"}}}`, or
  503 with the failing check `down`. Results are reused for a second, so a burst of probes can't hammer the
  dependencies. Failures are logged, never returned. The service starts while any of them is down: each is connected
  on first use, and `/health/ready` reports unready until all three answer. `/health/live` checks no dependency: it
  answers 200 with `{"status":"up"}` while the process serves HTTP.

How to probe the service on Kubernetes is in [Deployment](deployment.md#health-probes).

## Tracing export

**Span export is off by default.** The template ships no tracing backend; choosing one belongs to whatever deploys the
service. Spans and trace ids exist either way (they're in the logs), but go nowhere until you opt in:

```bash
OTEL_TRACES_EXPORTER=otlp OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318 make run
# or gRPC:
OTEL_TRACES_EXPORTER=otlp OTEL_EXPORTER_OTLP_PROTOCOL=grpc OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4317 make run
```

The other standard variables apply too: `OTEL_EXPORTER_OTLP_HEADERS`, `OTEL_EXPORTER_OTLP_TIMEOUT`,
`OTEL_TRACES_SAMPLER` (and `_ARG`), `OTEL_RESOURCE_ATTRIBUTES`. gRPC export is plaintext: put a collector next to the
service if the backend needs TLS. Trace context isn't sent to the OAuth provider (a third party) or to OpenFGA.

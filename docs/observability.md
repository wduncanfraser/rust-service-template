# Observability

The service writes logs, produces traces and metrics, and serves health endpoints. None of them needs a backend to run;
traces go nowhere until you turn export on.

## Logs

- **Format.** JSON on stdout, one object per line. Each request ends with an access-log line once it's answered.
- **Correlation.** Every line written during a request lists its spans under `spans`, starting with the request's server
  span, which carries `request_id` and `trace_id`. A trace leads straight to its logs and back.
- **Levels.** `LOG_LEVEL` sets the filter at startup: a level, or `tracing` directives such as
  `info,tower_http=debug`. `/logging` on the management port changes it while the service runs, without a restart
  that would lose the state you want to look at:

  ```sh
  curl localhost:9090/logging                                          # {"level":"info"}
  curl -X PUT localhost:9090/logging -d '{"level":"info,sqlx=debug"}'  # {"level":"sqlx=debug,info"}
  ```

  A change applies to that replica until it restarts, and is logged at WARN with the old and new filters. Directives
  that don't parse are a 400 and change nothing.
- **Request ids.** The request id is the client's `X-Request-Id` if it's well-formed, and a generated one otherwise
  ([API at a glance](../README.md#api-at-a-glance)).

## Tracing

The code creates `tracing` spans, and `telemetry::init` turns them into OpenTelemetry spans. Only this crate's spans are
exported, not the debug spans of libraries such as hyper.

- **Inbound HTTP.** Each request gets a server span named by route (such as `GET /api/v1/todo-lists/{list-id}`). It
  continues the caller's trace if the request carries one (`traceparent`).
- **Database.** One client span per repository function (such as `SELECT todo_list`), from `#[tracing::instrument]`.
- **Redis.** One span per session-store call, named for its command (`GET`, `SET`, ...).
- **OpenFGA.** `openfga.check`, `openfga.listObjects` and the other calls.
- **Outbound HTTP.** The Discord sign-in.
- **Trace context.** Requests to OpenFGA carry the trace context (`traceparent`), so OpenFGA's own spans can join the
  trace when it exports them. Requests to Discord don't: Discord is a third party, with no use for the service's trace
  ids or baggage.

**Export is off by default.** The template ships no tracing backend; choosing one belongs to whoever deploys the
service. Spans and trace ids exist either way (they're in the logs), but go nowhere until you opt in:

```bash
OTEL_TRACES_EXPORTER=otlp OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318 make run
# or gRPC:
OTEL_TRACES_EXPORTER=otlp OTEL_EXPORTER_OTLP_PROTOCOL=grpc OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4317 make run
```

The other standard variables apply too: `OTEL_EXPORTER_OTLP_HEADERS`, `OTEL_EXPORTER_OTLP_TIMEOUT`,
`OTEL_TRACES_SAMPLER` (and `_ARG`) and `OTEL_RESOURCE_ATTRIBUTES`. gRPC export is plaintext; if the backend needs TLS,
run a collector next to the service.

**Sampling.** By default every request is traced (`parentbased_always_on`): its spans are recorded and, with export
on, sent. Under heavy traffic that costs CPU in the service and storage in the backend. The usual setting in production
is to keep a share of traces, chosen by trace id:

```bash
OTEL_TRACES_SAMPLER=parentbased_traceidratio
OTEL_TRACES_SAMPLER_ARG=0.1   # keep 10% of new traces
```

A request that arrives with a `traceparent` follows the caller's choice, so each trace is kept or dropped whole. A
request that isn't sampled still has a trace id in its logs and passes it on to OpenFGA; only its spans aren't recorded.

## Metrics

Metrics are OpenTelemetry instruments, named by the semantic conventions. They include HTTP request duration, database
operation duration (from the Postgres and Redis spans), Postgres pool connections, process metrics (Linux only), Tokio
runtime metrics, and the [job metrics](background-jobs.md#monitoring).

They're served in Prometheus format at `/metrics` by default, on the management port (`SERVER_MANAGEMENT_PORT`, 9090)
and without authentication, never on the API's port ([Deployment](deployment.md#ports)). Probes and scrapes aren't
traced or counted as HTTP requests. `OTEL_METRICS_EXPORTER=otlp` pushes them to the OTLP endpoint instead (every 60
seconds, set by `OTEL_METRIC_EXPORT_INTERVAL`), and `prometheus,otlp` does both.

## Health

Both endpoints are on the management port, like `/metrics`.

- **`/health/live`** checks no dependency: it answers 200 with `{"status":"up"}` while the process serves HTTP. A
  dependency outage never gets the service restarted.
- **`/health/ready`** pings Postgres and Redis, and asks OpenFGA for the store's model. It answers 200 with
  `{"status":"up","details":{"postgres":{"status":"up"},"redis":{"status":"up"},"openfga":{"status":"up"}}}`, or 503
  with the failing check marked `down`.
- **Answers.** Each check has a 2-second timeout. Results are reused for 1 second, so a burst of probes can't hammer the
  dependencies. Failures are logged, never returned.
- **Starting without dependencies.** The service starts while Postgres, Redis or OpenFGA is down. Each is connected on
  first use, and `/health/ready` reports unready until all three answer.

How to point Kubernetes probes at these is in [Deployment](deployment.md#health-probes).

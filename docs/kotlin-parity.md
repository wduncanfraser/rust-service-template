# Parity with ktor-koin-template

This template is a Rust port of [ktor-koin-template](https://github.com/wduncanfraser/ktor-koin-template), alongside
[go-service-template](https://github.com/wduncanfraser/go-service-template). All three serve the **same API on the same
database schema**, so a frontend, load test or database built against one works with the others. This file is for people
maintaining the templates. If you forked this one to build a service, delete it.

## Shared

Keep these identical in every repo. A change to one belongs in the others in the same release.

| What | Rust | Kotlin |
|---|---|---|
| OpenAPI contracts | `contracts/` | `contracts/` |
| Bundled spec | `api/openapi/todo.yaml` | `src/main/resources/openapi/todo.yaml` |
| Migrations | `db/migrations/` | `db/migrations/` |
| Migrations image | `db/Dockerfile` | `db/Dockerfile` |
| Image pin drift check | `scripts/check-image-pins.sh` (only `COPIES` differs) | `scripts/check-image-pins.sh` |
| Dev DB init | `db/dev/init-db.sh` | `db/dev/init-db.sh` |
| Authorization model and provisioner | `fga/` | `fga/` |
| k6 load test and generated client | `e2e/` (README differs only in the spec path) | `e2e/` |
| Contract lint, YAML lint, Codecov config | `redocly.yaml`, `.yamlfmt.yaml`, `codecov.yml` | same files |
| Compose credentials template | `.env.example` | `.env.example` |
| Merge queue | `.mergify.yml` | `.mergify.yml` |
| Dependabot fixups | `.github/workflows/dependabot-fixups.yml` (image pins only) | same file, plus the lockfile |

The files were copied from go-service-template and match Go byte for byte, except `.yamllint.yml` (it ignores `target/`
and `.tools/` instead of `bin/`) and the batching comment in `.mergify.yml`, which gives the `Cargo.lock` reason.

Environment variables have the same names and defaults as Go's, including `SERVER_PORT`, `SERVER_SHUTDOWN_TIMEOUT` and
`LOG_LEVEL`. Kotlin differs in two ways: its `DATABASE_URL` default is an R2DBC URL
(`r2dbc:postgresql://localhost:5432/todo`), and its shutdown settings are `KTOR_SHUTDOWN_GRACE_PERIOD` and
`KTOR_SHUTDOWN_TIMEOUT` instead of `SERVER_SHUTDOWN_TIMEOUT`.

`JOBS_WORKERS`, `JOBS_RETENTION` (`336h`) and `JOBS_POLL_INTERVAL` (`1s`) are the same in all three, as is the `job`
table and its semantics:

- claims use `FOR UPDATE SKIP LOCKED`, with a lease of the longest handler timeout plus a minute;
- each kind has a timeout (default 4 minutes) and a maximum number of attempts (default 20, stored in the row);
- backoff is 2^attempts seconds, at most an hour, with 50–100% jitter;
- recurring rows are keyed by kind, and `jobs.purge_dead` runs hourly;
- the kinds, their settings and their payloads are shared, so any template's workers run the others' jobs. They are
  `authorization.delete_tuples` (100 attempts) with `{"type":"<type>","id":...}`, the type as named in the authorization
  model (`todo_list`, `todo`), and the hourly `idempotency.purge_expired`;
- the metrics are `jobs_runs_total{kind,outcome}` and the gauges `jobs_due`, `jobs_dead` and `jobs_lag_seconds`, by
  `kind` and sampled every 15 seconds.

`IDEMPOTENCY_TTL` (`24h`) is the same in all three, as is the `idempotency_key` table and its semantics:

- keys are scoped to the user;
- the fingerprint is the hex SHA-256 of `METHOD path\nbody`, so any template replays the others' keys;
- the claim, in the create's transaction, waits for a concurrent request with the same key;
- a key reused for a different request is a 422 `idempotency-key-reused` with a `header` item.

Kotlin and Go send a replay's stored body as stored. Rust returns the generated response types, so it parses the stored
body and encodes it again. Its own keys replay the same bytes. A key first used on Kotlin or Go replays Rust's encoding
of that body, whose member order can differ.

Logs are one JSON object per line on stdout in all three, with the request id and trace id on lines written during a
request. Other field names follow each library (`tracing` here, `slog` in Go, logstash-logback-encoder in Kotlin).

Compose has the same services and images. It publishes OpenFGA's gRPC port (8081) instead of its HTTP port, since the
Rust client uses gRPC; `OPENFGA_APIURL` therefore points at the gRPC endpoint.

## Behavioral differences

The last column says how each difference is resolved. "Planned" names the behavior every template is moving to; "No"
marks a deliberate difference.

| Behavior | Rust | Kotlin | Resolution |
|---|---|---|---|
| Replaying a create whose response was stored before resources had a `version` (within `IDEMPOTENCY_TTL` of the upgrade) | a 500: the stored body no longer decodes as the contract type the generated handler returns | the stored 201, without an `ETag`, as in Go | No: a transition-only case, and the generated responses are typed |
| An empty `description` | item `GENERIC_VALIDATION_ERROR` (`Is invalid.`) | item `INVALID_SIZE`, as in Go | Until openapi-to-rust reports the failing branch of a nullable field: it validates `nullable` as `anyOf: [string, null]` and reports only the `anyOf` ([openapi-to-rust#142](https://github.com/gpu-cli/openapi-to-rust/issues/142)) |
| Session cookie lifetime | `Max-Age` until the session expires, as in Go | a fixed `Max-Age` of 7 days, renewed when sign-in or a refresh sends the cookie again | Undecided |

Everything else at the HTTP edge matches Kotlin and Go:

- problem types, titles and details (not-found, forbidden, validation and server-error messages), and `instance` as
  `urn:request:<X-Request-Id>`;
- `errors` holds the contract's error items, with the same codes, pointers and details. The one difference is an
  unparsable query parameter. Kotlin and Go name it (`parameter: pageSize`). Rust can't, because the generated router
  parses the query string as a whole, so its item has the code `INVALID_FORMAT` and no source;
- path ids: only the hyphenated form, in any case, and a malformed one is a 404;
- paging defaults and bounds, `name` lengths counted in characters, and unset optional fields omitted from responses;
- a 401 Problem for any `/api/v1` or `/sessions` request without a session, checked before routing;
- a 405 Problem with an `Allow` header for a wrong method, and a 404 Problem for an unknown path. `Allow` lists methods
  as each framework formats them (`GET,HEAD,POST` here, `GET, POST` in Kotlin and Go);
- request bodies: a 415 Problem for a body that isn't JSON, and a 413 Problem over `SERVER_MAX_BODY_BYTES` (1 MiB by
  default), with or without a Content-Length. The 413's `title` is the framework's status text: `Payload Too Large` here
  and in Kotlin, `Request Entity Too Large` in Go;
- the incoming `X-Request-Id` rule (1–128 of `A-Z a-z 0-9 . _ + / = -`);
- sign-in: the OAuth `state` cookie (cleared on every callback), a 401 for a callback without `code`, a mismatched state
  or a rejected code, and a 502 when Discord is unavailable;
- sessions: `/sessions` without tokens, the Redis key layout, and refresh within a day of expiry;
- lock timeouts are 500s;
- CORS allows the `http` and `https` origins of each `CORS_ALLOWEDHOSTS` entry, with credentials, and refuses a wildcard
  at startup. Any other origin is served without `Access-Control-Allow-Origin`. tower-http still sends
  `Access-Control-Allow-Credentials: true`, which a browser ignores without an allowed origin;
- startup: all three refuse to start without the OAuth client id and secret, or without a session signing key of at
  least 32 bytes. They start while Postgres, Redis or OpenFGA is down, with `/health/ready` unready (and `/health/live`
  up) until all three answer. The OpenFGA store and model are resolved on first use, and kept.

The signed cookie is `<id>/<hex HMAC-SHA256>` in all three. Rust and Kotlin percent-encode the `/` as `%2F` and accept
either form; Go sends and accepts only the plain `/`, so a Rust or Kotlin session doesn't work in Go.

## Code generation

openapi-to-rust generates from a copy of the spec with `ProblemDetails` renamed to `ApiProblem`, because the generator's
own validation type shadows that name ([openapi-to-rust#140](https://github.com/gpu-cli/openapi-to-rust/issues/140)).
The wire format is the same in all templates; only the Rust type name differs. Don't rename the shared schema to avoid
this: it changes the generated code in the other templates and in `e2e/`.

The generated trait methods receive only the parsed parameters, not the request. The session middleware hands the user
to the handlers through a `tokio::task_local!`, and the request-id middleware does the same for problem `instance`s.
Kotlin and Go read both from the request.

## Implementation differences

These don't change behavior:

- **Queries.** sqlx macros check every query at compile time against `.sqlx/`, and map rows straight into domain types.
  Kotlin generates jOOQ classes from a live database; Go generates from `db/queries/*.sql` with sqlc and builds the
  filtered todo listing with squirrel. Rust keeps that listing static, with a nullable filter parameter.
- **Integration test isolation.** Each Rust test gets its own database cloned from a migrated template, and tests run in
  parallel. Kotlin and Go share one database and truncate it between tests.
- **Migrations in tests.** Rust and Kotlin build and run the migrations image; Go applies `db/migrations` with the
  dbmate Go library.
- **OpenFGA client.** Rust uses gRPC (openfga-client); Kotlin and Go use the official SDKs over HTTP.
- **OpenFGA store lookup by name.** Rust fails the lookup if more than one store has the name; Kotlin and Go take the
  first match. With `OPENFGA_STOREID` set, all three use the id.
- **OpenFGA in tests.** Rust provisions with the `fga/provision` image; Go and Kotlin create the store and write the
  model with the SDK.
- **Service errors.** Rust returns one error enum per module; Kotlin uses `kotlin-result` with sealed error types, Go
  typed errors matched with `errors.As`. The cases are the same.
- **OAuth client.** Rust calls Discord's token and identity endpoints with reqwest directly (the `oauth2` crate pins an
  older reqwest); Kotlin uses Ktor's OAuth plugin, Go `golang.org/x/oauth2`. All three test the callback and session
  refresh against a stand-in for Discord: a local server in Rust and Go, a mock-engine `HttpClient` in Kotlin.
- **API handlers.** The generated traits follow the spec's tags, so `todo_list::api` implements `TodoListsApi`,
  including the operations on a list's todos, as Kotlin's `TodoListController` does. Those pass through to `todo::api`,
  where the todo logic lives, as in Go's `todo` package (Go combines per-package handlers by embedding, which Rust trait
  impls can't do).
- **HTTP tests.** Rust sends requests through the router in process (`tower::ServiceExt::oneshot`); Kotlin uses Ktor's
  `testApplication`, Go an `httptest.Server`.
- **Dependency checks.** Rust runs cargo-deny (advisories, licences, banned crates, sources); Kotlin submits its Gradle
  dependency graph so Dependabot alerts cover it, and Go runs govulncheck. GitHub reads `Cargo.lock` directly, so Rust
  needs no graph submission.
- **Test results in Codecov.** Kotlin and Go upload JUnit results for flaky-test tracking; Rust uploads coverage only.
  Stable libtest has no JUnit or JSON output, and cargo-nextest runs each test in its own process, which would start the
  integration tests' shared containers once per test.
- **Atomic tuple writes.** All three write tuples inside the database transaction. In Rust a failed write returns early
  with `?`, which drops the uncommitted transaction and so rolls it back.

## Observability differences

These are deliberate. They don't change the API, but they change what an operator sees.

| What | Rust | Go | Kotlin |
|---|---|---|---|
| Metrics library | OpenTelemetry metrics → Prometheus (`/metrics`) or OTLP, by `OTEL_METRICS_EXPORTER` | OpenTelemetry metrics → Prometheus | Micrometer → Prometheus |
| HTTP metric | `http_server_request_duration_seconds`, semconv labels | same | `ktor_http_server_requests_seconds` |
| DB metrics | `db_client_operation_duration_seconds` from the repository spans; pool `db_client_connection_count`/`_max` | `db_client_operation_duration_seconds` (otelpgx), `pgxpool_*` | R2DBC pool gauges |
| Runtime metrics | semconv `process_*` (Linux only) and `tokio_*`, from third-party OpenTelemetry instrumentation crates | Go runtime and Prometheus process collectors | JVM binders |
| Postgres spans | one per repository function (`SELECT todo_list`), hand-instrumented: sqlx has no OpenTelemetry instrumentation | one per query (otelpgx) | one per query (R2DBC) |
| Redis spans | one per session-store method, named for its command (`GET`, `SET`, `DEL`, `ZRANGE`) | one per command (redisotel) | one per command (Lettuce) |
| Trace propagation to OpenFGA and Discord | none | both (instrumented HTTP client) | Discord only |
| Log correlation | `request_id` and `trace_id` on the server span, inside each line's `spans` list | top-level `request_id`, `trace_id`, `span_id` | `trace_id` via the MDC appender |
| `/health/ready` | Postgres, Redis and OpenFGA, cached 1 s; `{"status","details":{"postgres","redis","openfga"}}` | same checks and cache, the health library's body | Cohort: Postgres, Redis, OpenFGA, Cohort's body |
| `/health/live` | `{"status":"up"}`, no checks | the health library's body, no checks | Cohort: thread deadlocks |
| OTLP protocols | `http/protobuf` (default) and plaintext `grpc` | autoexport: both | autoconfigure: both |

`OTEL_TRACES_EXPORTER` defaults to `none` in all three.

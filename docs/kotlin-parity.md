# Parity with ktor-koin-template

This template is a Rust port of [ktor-koin-template](https://github.com/wduncanfraser/ktor-koin-template), alongside
[go-service-template](https://github.com/wduncanfraser/go-service-template). All three serve the **same API on the same
database schema**, so a frontend, load test or database built against one works with the others. This file is for
people maintaining the templates. If you forked this one to build a service, delete it.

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

The files were copied from go-service-template and match Go byte for byte, except `.yamllint.yml` (it ignores
`target/` and `.tools/` instead of `bin/`) and the batching comment in `.mergify.yml`, which gives the `Cargo.lock`
reason.

Environment variables have the same names and defaults as Go's, including `SERVER_PORT`, `SERVER_SHUTDOWN_TIMEOUT`
and `LOG_LEVEL`. Kotlin differs in two ways: its `DATABASE_URL` default is an R2DBC URL
(`r2dbc:postgresql://localhost:5432/todo`), and its shutdown settings are `KTOR_SHUTDOWN_GRACE_PERIOD` and
`KTOR_SHUTDOWN_TIMEOUT` instead of `SERVER_SHUTDOWN_TIMEOUT`.

Logs are one JSON object per line on stdout in all three, with the request id and trace id on lines written during a
request. Other field names follow each library (`tracing` here, `slog` in Go, logstash-logback-encoder in Kotlin).

Compose has the same services and images. It publishes OpenFGA's gRPC port (8081) instead of its HTTP port, since the
Rust client uses gRPC; `OPENFGA_APIURL` therefore points at the gRPC endpoint.

## Behavioral differences

The last column says how each difference is resolved. "Planned" names the behavior every template is moving to; "No"
marks a deliberate difference.

| Behavior | Rust | Kotlin | Resolution |
|---|---|---|---|
| Schema violations (missing field, wrong type, empty `name`, `pageSize` out of range) | 400, as in Go: the generated router's 422 is rewritten | 400 for missing fields and paging, 422 for an empty `name` | Undecided |
| Body of a schema-violation 400 | `detail` "The request doesn't match the API contract", and `errors` (field → the generator's messages) | `detail` is the parser's message (a missing field names the generated class); paging has its own messages; no `errors`. Go: the validator's message, including the schema | Planned: the service's own messages and field names |
| Wrong method on an API path | 405 Problem with an `Allow` header | 405, empty body (Go: 404 Problem) | Planned: Rust's |
| Wrong method or unknown API path without a session | 302 to `/login`, as in Go | 405 or 404, without checking the session | Planned: 401 Problem for every unauthenticated API call |
| Unknown path under `/api/v1` with a session | 404 Problem, as in Go | 404, empty body | No |
| Request body over 2 MiB | 413 Problem | accepted (Go too) | Planned: an explicit, configurable limit in every template |
| `name` length limit | counted in characters, as in Go | counted in UTF-16 units (an emoji counts 2) | Planned: characters |
| Path UUID without hyphens, in braces or as `urn:uuid:` | accepted, as in Go | 404 | Planned: canonical form only |
| Incoming `X-Request-Id` kept | up to 64 of `[A-Za-z0-9._-]`, as in Go | any length of `[a-z0-9+/=-]` | Planned: one rule in all templates |
| Request from a disallowed CORS origin | served without CORS headers, as in Go | 403 | Planned: served without CORS headers |
| `/callback` without `code` | 401 Problem, as in Go | redirects to Discord again | Planned: 401 Problem |
| OAuth client id or secret unset | starts, as Go does | fails at startup | Planned: fails at startup |
| Postgres unreachable at startup | starts; connections open on first use | fails at startup (Go too) | Planned: start, and report not ready until Postgres answers |

Everything else at the HTTP edge matches Kotlin and Go: problem types, titles and details (not-found, forbidden,
validation and server-error messages), `instance` as `urn:request:<X-Request-Id>`, malformed path ids as 404, paging
defaults and bounds, the 302 to `/login` without a session, the OAuth `state` cookie and its 401 on mismatch,
`/sessions` without tokens, the Valkey key layout, and refresh within a day of expiry. A request body that isn't JSON
is a 415 Problem, as in Kotlin (Go: 400). Lock timeouts are 500s in all three.

The signed cookie is `<id>/<hex HMAC-SHA256>` in all three. Rust and Kotlin percent-encode the `/` as `%2F` and accept
either form; Go sends and accepts only the plain `/`, so a Rust or Kotlin session doesn't work in Go.

## Code generation

openapi-to-rust generates from a copy of the spec with `ProblemDetails` renamed to `ApiProblem`, because the generator's
own validation type shadows that name ([openapi-to-rust#140](https://github.com/gpu-cli/openapi-to-rust/issues/140)).
The wire format is the same in all templates; only the Rust type name differs. Don't rename the shared schema to avoid
this: it changes the generated code in the other templates and in `e2e/`.

The generated trait methods receive only the parsed parameters, not the request. The session middleware hands the
user to the handlers through a `tokio::task_local!`, and the request-id middleware does the same for problem
`instance`s. Kotlin and Go read both from the request.

## Implementation differences

These don't change behavior:

- **Queries.** sqlx macros check every query at compile time against `.sqlx/`, and map rows straight into domain
  types. Kotlin generates jOOQ classes from a live database; Go generates from `db/queries/*.sql` with sqlc and builds
  the filtered todo listing with squirrel. Rust keeps that listing static, with a nullable filter parameter.
- **Integration test isolation.** Each Rust test gets its own database cloned from a migrated template, and tests run
  in parallel. Kotlin and Go share one database and truncate it between tests.
- **Migrations in tests.** Rust and Kotlin build and run the migrations image; Go applies `db/migrations` with the
  dbmate Go library.
- **OpenFGA client.** Rust uses gRPC (openfga-client); Kotlin and Go use the official SDKs over HTTP.
- **OpenFGA store lookup by name.** Rust fails at startup if more than one store has the name; Go takes the first
  match. With `OPENFGA_STOREID` set, both use the id.
- **OpenFGA in tests.** Rust provisions with the `fga/provision` image; Go and Kotlin create the store and write the
  model with the SDK.
- **Service errors.** Rust returns one error enum per module; Kotlin uses `kotlin-result` with sealed error types, Go
  typed errors matched with `errors.As`. The cases are the same.
- **OAuth client.** Rust calls Discord's token and identity endpoints with reqwest directly (the `oauth2` crate pins
  an older reqwest); Kotlin uses Ktor's OAuth plugin, Go `golang.org/x/oauth2`. Rust's integration tests cover the
  callback against a local stand-in for Discord; Kotlin's cover `/login` and state mismatches, and Go's cover
  session refresh against a stand-in token endpoint.
- **API handlers.** The generated traits follow the spec's tags, so `todo_list::api` implements `TodoListsApi`,
  including the operations on a list's todos, as Kotlin's `TodoListController` does. Those pass through to
  `todo::api`, where the todo logic lives, as in Go's `todo` package (Go combines per-package handlers by embedding,
  which Rust trait impls can't do).
- **HTTP tests.** Rust sends requests through the router in process (`tower::ServiceExt::oneshot`); Kotlin uses Ktor's
  `testApplication`, Go an `httptest.Server`.
- **Dependency checks.** Rust runs cargo-deny (advisories, licences, banned crates, sources); Kotlin submits its
  Gradle dependency graph so Dependabot alerts cover it, and Go runs govulncheck. GitHub reads `Cargo.lock`
  directly, so Rust needs no graph submission.
- **Test results in Codecov.** Kotlin and Go upload JUnit results for flaky-test tracking; Rust uploads coverage only.
  Stable libtest has no JUnit or JSON output, and cargo-nextest runs each test in its own process, which would start
  the integration tests' shared containers once per test.
- **Atomic tuple writes.** All three write tuples inside the database transaction. In Rust a failed write returns
  early with `?`, which drops the uncommitted transaction and so rolls it back.

## Observability differences

These are deliberate. They don't change the API, but they change what an operator sees.

| What | Rust | Go | Kotlin |
|---|---|---|---|
| Metrics library | OpenTelemetry metrics → Prometheus (`/metrics`) or OTLP, by `OTEL_METRICS_EXPORTER` | OpenTelemetry metrics → Prometheus | Micrometer → Prometheus |
| HTTP metric | `http_server_request_duration_seconds`, semconv labels | same | `ktor_http_server_requests_seconds` |
| DB metrics | `db_client_operation_duration_seconds` from the repository spans; pool `db_client_connection_count`/`_max` | `db_client_operation_duration_seconds` (otelpgx), `pgxpool_*` | R2DBC pool gauges |
| Runtime metrics | semconv `process_*` (Linux only) and `tokio_*`, from third-party OpenTelemetry instrumentation crates | Go runtime and Prometheus process collectors | JVM binders |
| Postgres spans | one per repository function (`SELECT todo_list`), hand-instrumented: sqlx has no OpenTelemetry instrumentation | one per query (otelpgx) | one per query (R2DBC) |
| Valkey spans | one per session-store method, named for its command (`GET`, `SET`, `DEL`, `ZRANGE`) | one per command (redisotel) | one per command (Lettuce) |
| Trace propagation to OpenFGA and Discord | none | both (instrumented HTTP client) | Discord only |
| Log correlation | `request_id` and `trace_id` on the server span, inside each line's `spans` list | top-level `request_id`, `trace_id`, `span_id` | `trace_id` via the MDC appender |
| `/health` | Postgres and Valkey, cached 1 s; `{"status","details":{"postgres","valkey"}}` | same checks and cache, the health library's body | Cohort: pool, Valkey, thread deadlocks, Cohort's body |
| OTLP protocols | `http/protobuf` (default) and plaintext `grpc` | autoexport: both | autoconfigure: both |

`OTEL_TRACES_EXPORTER` defaults to `none` in all three.

# rust-service-template

A Rust web service template with an API-first (OpenAPI) design. The example domain is a small Todo API (todo lists,
and todos within them).

This template has Kotlin and Go siblings that serve the same API on the same schema. See
[docs/kotlin-parity.md](docs/kotlin-parity.md) if you maintain them; delete that file if you don't.

## Tech Stack

- **HTTP:** [axum](https://github.com/tokio-rs/axum) 0.8 on Tokio.
- **API code generation:** [openapi-to-rust](https://github.com/gpu-cli/openapi-to-rust) generates the request and
  response types, one trait per tag, and an axum router that validates requests against the spec.
- **Database:** PostgreSQL through [sqlx](https://github.com/launchbadge/sqlx), with every query checked against the
  schema at compile time.
- **Authorization:** relationship-based, with [OpenFGA](https://openfga.dev) over gRPC
  ([openfga-client](https://github.com/vakamo-labs/openfga-client)).
- **Authentication:** Discord OAuth 2.0 sign-in ([reqwest](https://github.com/seanmonstar/reqwest)), with sessions in
  [Valkey](https://valkey.io) ([redis-rs](https://github.com/redis-rs/redis-rs)) behind an HMAC-signed cookie.
- **HTTP middleware:** [tower-http](https://github.com/tower-rs/tower-http) (CORS, panic recovery) and small axum
  middleware of our own (request ids, access log, Problem Details).
- **Migrations:** [dbmate](https://github.com/amacneil/dbmate), shipped as a migrations image (`db/Dockerfile`).
- **Observability:** `tracing` for JSON logs and spans, exported as OpenTelemetry spans through
  [tracing-opentelemetry](https://github.com/tokio-rs/tracing-opentelemetry) (OTLP, off by default);
  [OpenTelemetry](https://github.com/open-telemetry/opentelemetry-rust) metrics, scraped on `/metrics` or pushed over
  OTLP, with process and Tokio runtime metrics; `/health`.
- **Tests:** unit tests next to the code; integration tests against real containers with
  [testcontainers](https://github.com/testcontainers/testcontainers-rs).
- **Toolchain:** Rust 1.100.1, pinned in `rust-toolchain.toml`.

## Layout

```text
api/                  todo-api crate: code generated from the spec (never edit api/src/generated/)
  openapi/todo.yaml   the bundled spec, built from contracts/
src/                  the service
  app.rs              the router, its middleware, and startup wiring
  http/               Problem Details, request ids, access log, rejection rewrite, paging parameters, Swagger UI
  authn/              sessions, signed cookies, Discord OAuth, /login /callback /logout /sessions
  telemetry/          logs, traces and metrics setup, the server span and HTTP metrics, /health and /metrics
  core/               shared building blocks: connection pool, paging, repository and service errors,
                      validation, authorization
  todo_list/, todo/   feature modules: domain types, repositories, services and API handlers
.sqlx/                cached query metadata the sqlx macros check against (generated; commit it)
tests/integration/    integration tests (Docker)
contracts/            OpenAPI source (multi-file)
db/                   migrations, schema dump, migrations image
fga/                  OpenFGA authorization model and provisioner
e2e/                  k6 load test
tools/                pins code-generation tool versions for Dependabot (never built)
```

## Configuration

Environment variables; unset ones take the defaults.

| Variable | Default | Meaning |
|---|---|---|
| `SERVER_PORT` | `8080` | Listen port |
| `SERVER_SHUTDOWN_TIMEOUT` | `15s` | How long in-flight requests may finish after SIGTERM or Ctrl-C (`90s`, `1m 30s`, `PT90S`) |
| `DATABASE_URL` | `postgres://localhost:5432/todo?sslmode=disable` | Postgres URL, without credentials |
| `DATABASE_USER` | `todo` | Database role |
| `DATABASE_PASSWORD` | `todo` | Its password (never logged) |
| `DATABASE_POOLSIZE` | `10` | Maximum pool connections |
| `OPENFGA_APIURL` | `http://localhost:8081` | OpenFGA's gRPC endpoint |
| `OPENFGA_STORENAME` | `todo` | The store to use when `OPENFGA_STOREID` is unset |
| `OPENFGA_STOREID` | unset | The store to use; set it in any shared environment |
| `REDIS_HOST` / `REDIS_PORT` / `REDIS_PASSWORD` | `localhost` / `6379` / `valkey` | Valkey, for sessions (password never logged) |
| `CORS_ALLOWEDHOSTS` | `localhost:5173` | Comma-separated hosts whose `http` and `https` origins may call the API |
| `AUTHENTICATION_SESSIONCOOKIENAME` | `example-cookie-id` | The session cookie's name |
| `AUTHENTICATION_SESSIONSIGNINGKEY` | a development key | Hex key that signs session cookies; set your own anywhere shared (never logged) |
| `AUTHENTICATION_OAUTH_CLIENTID` / `_CLIENTSECRET` | empty | The Discord application's credentials |
| `AUTHENTICATION_OAUTH_CALLBACKURL` | `http://localhost:8080/callback` | Where Discord sends the browser back; `https` makes cookies `Secure` |
| `AUTHENTICATION_OAUTH_POSTLOGINREDIRECTURL` | `http://localhost:5173` | Where the browser goes after signing in |
| `LOG_LEVEL` | `INFO` | Minimum log level, or a `tracing` filter such as `info,tower_http=debug` |
| `OTEL_TRACES_EXPORTER` | `none` | `otlp` to export spans; see [Observability](#observability) |
| `OTEL_METRICS_EXPORTER` | `prometheus` | Comma-separated: `prometheus` (serve `/metrics`), `otlp` (push), `none` |
| `OTEL_EXPORTER_OTLP_ENDPOINT` / `_PROTOCOL` | `http://localhost:4318` / `http/protobuf` | The OTLP collector, and `http/protobuf` or `grpc` (port 4317) |
| `OTEL_SERVICE_NAME` | `rust-service-template` | The service name on exported spans and metrics |

## Running Locally

```bash
make run              # the service alone
docker compose up     # the service plus Postgres, Valkey, OpenFGA, migrations and FGA provisioning
```

The service listens on `http://localhost:8080`; the API is under `/api/v1`, and Swagger UI at `/swagger`. Compose
publishes Postgres on 5432, Valkey on 6379 and OpenFGA's gRPC API on 8081.

Signing in needs a Discord application (Discord Developer Portal → Applications) with
`http://localhost:8080/callback` as a redirect URL. Copy `.env.example` to `.env` (git-ignored) and fill in the
credentials. Compose won't start the service without `.env`; a local run doesn't read it, so export it first:
`set -a; . ./.env; set +a`.

Then open `http://localhost:8080/login`.

Store names aren't unique in OpenFGA. Without `OPENFGA_STOREID`, the service looks the store up by name and fails to
start if no store, or more than one, has that name. Provisioning (`fga/provision`) creates exactly one `todo` store, so
the name works locally; set the id anywhere else.

## Build & Test Commands

```bash
make build             # compile the workspace
make test              # unit tests
make test-integration  # integration tests (Docker: Postgres, OpenFGA and Valkey via Testcontainers)
make cover             # both, with coverage: a summary, and target/codecov.json (cargo-llvm-cov)
make lint              # rustfmt check + clippy with warnings as errors (make lint-fix to apply fixes)
make deny              # dependency checks: advisories, licences, banned crates, sources (deny.toml)
make generate-api      # regenerate api/src/generated from api/openapi/todo.yaml
make generate-db       # regenerate .sqlx/ (needs a migrated database: docker compose up db dbmate)
make contracts-lint    # lint contracts/ (Docker)
make contracts-build   # bundle contracts/ → api/openapi/todo.yaml (Docker)
cargo test config::    # unit tests in one module
cargo test --test integration todo_repository   # integration tests in one module
```

## Code Generation

Generated code is committed, and CI fails if it drifts.

- **API.** Edit `contracts/todo/`, then run `make contracts-build` followed by `make generate-api`. Never edit
  `api/openapi/todo.yaml` or `api/src/generated/`.
- **Queries.** After adding or changing a query, or adding a migration, start a migrated database
  (`docker compose up db dbmate`) and run `make generate-db`. It rewrites `.sqlx/`, the query metadata the sqlx macros
  check queries against. Builds always use that cache (`SQLX_OFFLINE` in `.cargo/config.toml`), never a live database,
  so a query missing from it fails to compile. Applying migrations with dbmate also re-dumps `db/schema.sql`; commit
  that too.

### API code

`make generate-api` runs `scripts/generate-api.sh`, which:

1. installs the openapi-to-rust release pinned in `tools/Cargo.toml` into `.tools/` (once per version);
2. copies the spec to `target/codegen/`, renaming the `ProblemDetails` schema to `ApiProblem`;
3. generates `api/src/generated/` from that copy and formats it.

The rename works around [openapi-to-rust#140](https://github.com/gpu-cli/openapi-to-rust/issues/140): the generator
defines its own `ProblemDetails` type for request-validation errors, which shadows a spec schema of the same name.
Schema names never reach the wire, so the JSON is unchanged; in Rust, the spec's error body is `ApiProblem`. Remove the
rename from the script once the issue is fixed.

After regenerating, check `api/src/generated/REQUIRED_DEPS.toml` against `api/Cargo.toml`: the generator lists the
dependencies its output needs there.

### Migrations image

`db/Dockerfile` builds a **migrations image**: dbmate with `db/migrations/` baked in. Build and tag it alongside the
service image so each release ships its schema changes as a versioned artifact, and run it before the new service
version starts (a pre-deploy job, Helm hook or init container):

```bash
docker build -t todo-migrations db
docker run --rm -e DATABASE_URL="postgres://user:pass@host:5432/todo" todo-migrations
```

By default it waits for the database, runs `dbmate migrate --strict` (applies pending migrations in order, never
creates the database), runs as a non-root user, and skips the schema dump. Compose and CI use this image, so its
`FROM` line is the only place the dbmate image version is pinned. Compose overrides it for development: it mounts the
working tree's `db/` and writes `db/schema.sql` back after migrating.

## Data Layer

Each feature module has a `domain` module (the stored types, and what the repository writes) and a `repository`
module of async functions, one per query:

- **Connections.** A repository function takes a `&mut PgConnection`: a pooled connection, or `&mut *tx` inside a
  transaction. The service decides the transaction boundary. Functions that lock rows take a `&mut PgTransaction`
  instead, since a row lock outside a transaction ends at once.
- **Errors.** Every function returns `RepositoryResult<T>`. `RepositoryError` separates a missing row (`NotFound`), a
  constraint violation (a foreign key, for example), a lock timeout, a statement that changed more rows than expected,
  and any other database failure.
- **Locking.** `get_for_update` reads a row `FOR UPDATE` under a `SET LOCAL lock_timeout` of 5 seconds, so a contended
  lock becomes `RepositoryError::LockTimeout` instead of holding a pooled connection indefinitely.
- **Paged listings** run a count query and a page query. Run them in `core::database::begin_read_snapshot`, a
  `REPEATABLE READ READ ONLY` transaction: under Postgres's default isolation each statement takes a new snapshot, so a
  concurrent write could make the total disagree with the rows.
- **Static queries.** Every query is a `query!`/`query_as!` macro, checked at compile time. Optional filters are
  nullable parameters (`$2::bool IS NULL OR ...`); for a search with many optional criteria, build the query with
  `sqlx::QueryBuilder`, which is checked only at run time.
- **Todos are always matched on their id and their list id.** Authorization resolves a todo's permissions through its
  real parent list, whatever list id the URL names, so this match is what stops acting on a permitted todo through
  another list.

## Services

Each feature module has a `service` with one method per operation, called on behalf of a user (`TodoListService`,
`TodoService`). A service validates its input, checks permissions, and runs the repository calls in a transaction:

- **Checks come before the transaction.** A pooled database connection is never held across an OpenFGA call.
- **Tuple writes come inside it.** Creating a list writes its `owner` tuple, and creating a todo its `parent_list`
  tuple, before the transaction commits. If the write fails, the row is rolled back: nothing is saved that nobody can
  reach. Deletes remove the tuples the same way.
- **Errors are one enum per module** (`TodoListError`, `TodoError`): `NotFound` (the resource doesn't exist, or the
  user has no access to it), `Forbidden` (the user can read it but lacks the permission), `Invalid` (with every failed
  field rule) and `Unexpected` (the database or OpenFGA failed). `TodoError` also has `ListNotFound`, for operations on
  a list's todos.
- **Validation** (`core::validation`) is a small rule-based validator. Rules shared across modules, such as
  `item_name()`, live there; a module's own rules sit next to its input types. The generated router already rejects
  requests that break the spec; these checks guard the service itself.

## Authorization

Access control is relationship-based (ReBAC), with OpenFGA. The model is `fga/authorization-model.fga`, the source of
truth:

- A user is an `owner`, `editor` or `viewer` of a todo list, which gives them `can_read`, `can_write` and `can_delete`
  on it (owner: all three; editor: read and write; viewer: read).
- A todo has no relations of its own. Its `parent_list` tuple points at its list, and it inherits the list's
  permissions. Sharing a single todo would be a model change: give `type todo` its own relations and union them with
  the inherited ones. Services check a specific resource and write tuples generically, so their code wouldn't change.

`core::authorization::AuthorizationService` is the interface the services use; `OpenFgaAuthorizationService`
implements it.

- **`check`** tells "no access at all" from "can see it, can't do this": after a denied permission it checks
  `can_read`, and returns `NotFound` (reported as 404, so the resource's existence isn't revealed) or `Forbidden`
  (403).
- **`list_resource_ids`** returns everything a user can read, including what others shared with them; the listing
  endpoints query the database for those ids. It uses OpenFGA's `ListObjects`, which caps its result (1000 objects by
  default). That suits this template, not a service where a user can reach many resources: there, keep a "who can see
  what" table in the database, synced from OpenFGA's change feed, and join it into the listing query.
- **`delete_all_tuples_for`** removes every tuple a deleted resource takes part in, since OpenFGA has no cascading
  delete. It reads them, then deletes in chunks of 100 (OpenFGA's limit per write): first the todos' links to the
  list, then the relations on the list, so a partial failure never removes the caller's own grant first and the
  delete can be retried. Postgres and OpenFGA are separate systems: if cleanup fails before any chunk is deleted, the
  row delete rolls back; if it fails partway, the list is gone but some tuples remain until the delete is retried.

The store and its latest model are resolved once at startup. Provisioning a new model version takes effect at the next
start.

## Authentication

Users sign in with Discord (OAuth 2.0 authorization code flow, scope `identify`). The session lives in Valkey; the
browser holds only its id, signed.

- **`GET /login`** generates a random `state`, binds it to the browser with a 10-minute `oauth_state` cookie
  (`HttpOnly`, `SameSite=Lax` so it survives the redirect back from Discord), and redirects to Discord.
- **`GET /callback`** clears that cookie and checks the returned `state` against it before anything else, which stops
  login CSRF. It then exchanges the code, looks the user up, stores the session, sets the session cookie and redirects
  to `AUTHENTICATION_OAUTH_POSTLOGINREDIRECTURL`. Any failure is a 401 Problem Details.
- **`GET /logout`** deletes the session and the cookie, and redirects to `/login`.
- **`GET /sessions`** lists the signed-in user's live sessions as `{userId, expiration}`. Tokens never leave the server.

Sessions are stored as JSON at `session:<id>` and expire with the user's token. Each user's sessions are also indexed in
the sorted set `user:<user-id>:sessions`, scored by expiry, which `/sessions` reads (pruning expired entries). The
cookie holds `<id>/<hex HMAC-SHA256 of id>`, keyed by `AUTHENTICATION_SESSIONSIGNINGKEY`, and expires with the session.

`/api/v1` and `/sessions` require a session. The middleware (`authn::require_session`) verifies the cookie's signature,
loads the session, and redirects to `/login` if either fails. Within a day of expiry it refreshes the tokens first and
re-issues the cookie; if that fails, the user signs in again. Handlers read the user with `authn::current_user()`,
which the middleware sets for the request (a `tokio::task_local!`), because the generated trait methods receive only
the parsed parameters.

## Observability

- **Logs** are JSON on stdout. Every line written during a request lists its spans under `spans`, starting with the
  request's server span, which carries `request_id` and `trace_id`; each request ends with an access-log line.
- **Traces.** Each request gets a server span named by route (`GET /api/v1/todo-lists/{list-id}`), continuing the
  caller's trace if the request has a `traceparent` header. Under it are client spans for Postgres (one per repository
  function, e.g. `SELECT todo_list`), Valkey (`GET`, `SET`, ...), OpenFGA (`openfga.check`, `openfga.listObjects`,
  ...) and the OAuth provider. Instrumentation only creates `tracing` spans (`#[tracing::instrument]` on repository
  and session-store functions); `telemetry::init` turns them into OpenTelemetry spans. Only this crate's spans are
  exported, not the debug spans of libraries such as hyper.
- **Metrics** are OpenTelemetry instruments, named by the semantic conventions. By default they're served in
  Prometheus format at `/metrics`, where the names gain units and dots become underscores:
  - `http_server_request_duration_seconds` (labels `http_request_method`, `http_response_status_code`, and
    `http_route` when a route matched, so unknown paths can't grow the label set);
  - `db_client_operation_duration_seconds` (labels `db_system_name`, `db_operation_name`, `db_collection_name`),
    derived from the Postgres and Valkey spans by `telemetry::SpanMetricsLayer`;
  - `db_client_connection_count` (by `db_client_connection_state`, `idle` or `used`) and `db_client_connection_max`
    for the Postgres pool;
  - `process_*` (CPU time, memory, threads, open file descriptors, disk I/O; Linux only), from
    [opentelemetry-instrumentation-process](https://github.com/sandhose/opentelemetry-instrumentation-process), and
    `tokio_*` (workers, alive tasks, queue depths, busy time), from `opentelemetry-instrumentation-tokio`;
  - `target_info`, carrying the resource (`service_name`, SDK version).

  `OTEL_METRICS_EXPORTER=otlp` pushes them to the OTLP endpoint instead, every 60 s (`OTEL_METRIC_EXPORT_INTERVAL`,
  in ms), and `/metrics` answers 404; `prometheus,otlp` does both.
- **Health.** `/health` pings Postgres and Valkey (2 s timeout each): 200 with
  `{"status":"up","details":{"postgres":{"status":"up"},"valkey":{"status":"up"}}}`, or 503 with the failing check
  `down`. Results are reused for a second, so a burst of probes can't hammer the dependencies. Failures are logged,
  never returned.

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

## Testing

- **Unit tests** sit next to the code and need nothing external (`make test`).
- **Integration tests** (`tests/integration/`, `make test-integration`) need Docker. They use their own runner
  (`harness = false`, with libtest-mimic), because they share containers. `main` starts Postgres and OpenFGA once. It
  migrates a template database with the migrations image (built from `db/`), and provisions OpenFGA with the
  provisioning image (built from `fga/provision/`). It also starts Valkey, and serves a stand-in for Discord's token and
  identity endpoints on a local port. Each test then gets its own database cloned from the template, so tests run in
  parallel and never see each other's rows. They share the OpenFGA store and Valkey, so they use fresh ids and users.
  When the run ends, the containers are removed. Filtering and output work as with `cargo test`.

To add an integration test, write an `async fn name(cx: TestContext)` in a module under `tests/integration/` and list it
in that module's `tests![...]`. `TestContext` has the test's `pool`, the `authorization` service, and constructors for
the services. For HTTP tests, `cx.signed_in(user)` returns a client with a stored session (`cx.anonymous()`, one
without); it sends requests through the whole router in process, no port needed.

Tests that inspect telemetry install a `tracing` subscriber for their own thread only
(`tracing::subscriber::set_default`): the request runs on the test's thread, so its spans are captured, and parallel
tests are unaffected. Metrics need no such care: each test passes its own `telemetry::Metrics` to the app. `tests/integration/observability.rs` checks that a request's Postgres,
Valkey and OpenFGA spans share its trace, that consecutive requests get separate traces, and that an incoming
`traceparent` is continued.

## Container

The `Dockerfile` builds a release binary on `rust:<version>-slim-trixie` and copies it into
`gcr.io/distroless/cc-debian13:nonroot`: glibc and libgcc only, no shell or package manager, running as a non-root
user. The build uses the toolchain in `rust-toolchain.toml`, installing it if the base image is older, and checks
queries against `.sqlx/`, so it needs no database.

Dependencies compile in their own layer, with [cargo-chef](https://github.com/LukeMathWalker/cargo-chef): a `planner`
stage reduces the workspace to a recipe (manifests, lockfile, toolchain), and the `build` stage runs `cargo chef cook`
on it before copying in the sources. A change to the service's code reuses that layer and rebuilds only the service;
a dependency or toolchain change rebuilds it. cargo-chef's version is pinned in `tools/Cargo.toml`. CI keeps the
layers in the GitHub Actions cache (one scope per image).

## Continuous Integration

`.github/workflows/delivery.yml` runs:

- yamllint, actionlint and the Redocly contract lint;
- rustfmt and clippy (warnings are errors);
- unit and integration tests in one run with coverage ([cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov);
  the generated API code is left out), uploaded to Codecov (`codecov.yml`; needs a `CODECOV_TOKEN` secret);
- API codegen drift: re-bundle the contracts, regenerate, then `git diff`;
- DB drift: run the migrations image against Postgres (re-dumping `db/schema.sql`), check `.sqlx/` against the
  migrated schema with `cargo sqlx prepare --check`, then `git diff`;
- image pin drift: `scripts/check-image-pins.sh`;
- dependency checks with [cargo-deny](https://github.com/EmbarkStudios/cargo-deny) (`deny.toml`): licences (permissive
  only), banned crates (OpenSSL: TLS is rustls) and sources (crates.io only) as a required check, and RustSec
  advisories in a separate job that isn't required, so a newly published advisory doesn't block unrelated PRs;
- Docker builds of the service and migrations images (layers cached in the GitHub Actions cache), each with a Trivy
  scan.

`required-pr-checks` aggregates the results for branch protection and Mergify. Dependabot covers Cargo (root and
`tools/`), the Rust toolchain, Actions, Docker and compose; it updates `Cargo.lock` in the same PR.

Container images are pinned in `compose.yaml` and the Dockerfiles, which Dependabot updates, and copied into
integration tests (`tests/`) and the workflow's `services:`, which it can't see. `scripts/check-image-pins.sh` fails CI
(`lint-image-pins`) when a copy's tag differs. On Dependabot PRs, `.github/workflows/dependabot-fixups.yml` runs it with
`--fix` and pushes the result to the PR branch, so CI tests the new image. It pushes with a token stored as the
Dependabot secret `DEPENDABOT_PUSH_TOKEN` (Settings → Secrets and variables → Dependabot; a fine-grained token with
**Contents: read and write** on this repo), because a push made with the default `GITHUB_TOKEN` doesn't re-run CI.
Without the secret the workflow skips with a warning; run `scripts/check-image-pins.sh --fix` on the PR branch and push
instead.

## API Behavior

Every error is RFC 9457 Problem Details (`application/problem+json`): `type`, `title` (the status text), `status`,
`detail`, `instance` (`urn:request:<request id>`) and, for field errors, `errors` (field → messages).

| Status | `type` (under `https://example.com/errors/`) | When |
|---|---|---|
| 400 | `bad-request` | The request breaks the spec: malformed JSON, an unparsable parameter, a missing field, a wrong type, an empty `name`, a `pageSize` outside 1–100. `errors` names the fields, never the submitted values. |
| 401 | `unauthorized` | Sign-in failed (`/callback`) |
| 403 | `forbidden` | The user can read the resource but lacks the permission: `Forbidden: missing 'can_write' on listId=<id>` |
| 404 | `not-found` | The resource doesn't exist, the user can't read it, or the id isn't a UUID: `Todo list not found: listId=<id>` |
| 422 | `unprocessable-entity` | The service's own rules: a name over 255 characters, an empty description |
| 500 | `server-error` | Anything unexpected, panics included. The cause is logged, never returned. |

Requests are checked against the spec by the generated router before any handler runs; a middleware
(`http::contract`) rewrites its rejections into the shape above. Lock timeouts are 500s too.

A request without a valid session gets `302 Found` to `/login`, not a 401: the API serves a browser frontend.

Every response carries `X-Request-Id`: the client's, if it sent a well-formed one (1–64 of `A-Z a-z 0-9 . _ -`),
otherwise a generated one. Every log line written during the request carries it (on the server span), including the
access log line each request ends with.

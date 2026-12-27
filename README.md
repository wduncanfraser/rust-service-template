# rust-service-template

A Rust web service template with an API-first (OpenAPI) design. The example domain is a small Todo API (todo lists, and
todos within them).

## Tech Stack

- **HTTP:** [axum](https://github.com/tokio-rs/axum) on Tokio.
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
  OTLP, with process and Tokio runtime metrics; `/health/live` and `/health/ready`.
- **Tests:** unit tests next to the code; integration tests against real containers with
  [testcontainers](https://github.com/testcontainers/testcontainers-rs).
- **Toolchain:** pinned in `rust-toolchain.toml`.

## Layout

```text
api/                  todo-api crate: code generated from the spec (never edit api/src/generated/)
  openapi/todo.yaml   the bundled spec, built from contracts/
src/                  the service
  app.rs              the router, its middleware, and startup wiring
  http/               the server, Problem Details, request ids, access log, rejection rewrite, paging parameters
  authn/              sessions, signed cookies, Discord OAuth, /login /callback /sessions, POST /logout
  telemetry/          logs, traces and metrics setup, the server span and HTTP metrics, /health/*, /metrics, /logging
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
docs/                 topic documentation (below)
```

## Running Locally

1. Create a Discord application (Discord Developer Portal → Applications) with `http://localhost:8080/callback` as a
   redirect URL.
2. Copy `.env.example` to `.env` (it's git-ignored). Fill in the Discord credentials, and set
   `AUTHENTICATION_SESSIONSIGNINGKEY` to a new key from `openssl rand -hex 32`.
3. Start the dependencies (Postgres, Valkey, OpenFGA), run the migrations and provision OpenFGA:
   ```bash
   docker compose up db valkey dbmate openfga-migrate openfga fga-provision
   ```
4. Export `.env`, which a local run doesn't read, and run the service:
   ```bash
   set -a; . ./.env; set +a
   make run
   ```
5. Open `http://localhost:8080/login` to sign in. Afterwards the browser goes to the frontend: `http://localhost:5173`,
   svelte-template's development server (`http://localhost:80/`, its container, when compose runs the service). Run
   svelte-template too; without it that page doesn't load, though the session cookie is already set.

Or run everything, the service included, with `docker compose up`. Compose won't start the service without `.env`.

The service listens on `http://localhost:8080`. The API is under `/api/v1`. Compose publishes Postgres on 5432, Valkey
on 6379, OpenFGA on 8081, and the management port (health, metrics and the log level) on 9090. Traces are recorded but
exported nowhere by default; [Observability](docs/observability.md#tracing) shows how to send them to an OTLP backend.

Store names aren't unique in OpenFGA. Without `OPENFGA_STOREID`, the service looks the store up by name on first use,
and the lookup fails if no store, or more than one, has that name. Provisioning (`fga/provision`) creates exactly one
`todo` store, so the name works locally; set the id anywhere else.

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

## Configuration

Environment variables; unset ones take the defaults.

| Variable | Default | Meaning |
|---|---|---|
| `SERVER_PORT` | `8080` | Listen port for the API, sign-in and logout |
| `SERVER_MANAGEMENT_PORT` | `9090` | Listen port for `/health/live`, `/health/ready`, `/metrics` and `/logging`; don't expose it publicly |
| `SERVER_MAX_BODY_BYTES` | `1048576` (1 MiB) | Largest API request body, at most 64 MiB; a larger one is a 413 |
| `SERVER_SHUTDOWN_TIMEOUT` | `15s` | How long in-flight requests and running jobs may finish after SIGTERM or Ctrl-C (`90s`, `1m 30s`, `PT90S`) |
| `DATABASE_URL` | `postgres://localhost:5432/todo?sslmode=disable` | Postgres URL, without credentials |
| `DATABASE_USER` | `todo` | Database role |
| `DATABASE_PASSWORD` | `todo` | Its password (never logged) |
| `DATABASE_POOLSIZE` | `10` | Maximum pool connections; see [Pool size](docs/database.md#pool-size) |
| `DATABASE_ACQUIRETIMEOUT` | `5s` | The longest a request or job waits for a pool connection; past it the call fails (a request gets a 500, and the cause is logged) |
| `DATABASE_STATEMENTTIMEOUT` | `30s` | Postgres `statement_timeout` on every pooled connection; a statement that runs longer is cancelled, failing the call the same way |
| `OPENFGA_APIURL` | `http://localhost:8081` | OpenFGA's gRPC endpoint |
| `OPENFGA_STORENAME` | `todo` | The store to use when `OPENFGA_STOREID` is unset |
| `OPENFGA_STOREID` | unset | The store to use; set it in any shared environment |
| `JOBS_WORKERS` | `8` | [Background jobs](docs/background-jobs.md) this replica runs at once; `0` runs none |
| `JOBS_RETENTION` | `336h` | How long a dead or orphaned job is kept before it's purged (14 days) |
| `JOBS_POLL_INTERVAL` | `1s` | How long an idle job worker waits before looking for due jobs again |
| `IDEMPOTENCY_TTL` | `24h` | How long an `Idempotency-Key` is remembered; a retry after this creates again |
| `REDIS_HOST` / `REDIS_PORT` / `REDIS_PASSWORD` | `localhost` / `6379` / `valkey` | Valkey, for sessions (password never logged) |
| `CORS_ALLOWEDORIGINS` | unset | Comma-separated origins that may call the API from a browser, with credentials (the session cookie), e.g. `https://app.example.com`. List `https` origins only outside development. A wildcard or a path is refused at startup |
| `AUTHENTICATION_SESSIONCOOKIENAME` | `example-cookie-id` | The session cookie's name |
| `AUTHENTICATION_SESSIONSIGNINGKEY` | required | Hex key that signs session cookies, at least 32 bytes (generate one with `openssl rand -hex 32`; never logged); the service won't start without it |
| `AUTHENTICATION_OAUTH_CLIENTID` / `_CLIENTSECRET` | required | The Discord application's credentials; the service won't start without them |
| `AUTHENTICATION_OAUTH_CALLBACKURL` | `http://localhost:8080/callback` | Where Discord sends the browser back; `https` makes cookies `Secure` |
| `AUTHENTICATION_OAUTH_POSTLOGINREDIRECTURL` | `http://localhost:5173` | Where the browser goes after signing in |
| `LOG_LEVEL` | `INFO` | Minimum log level, or a `tracing` filter such as `info,tower_http=debug`, at startup; change it while the service runs with `/logging` on the management port |
| `OTEL_TRACES_EXPORTER` | `none` | `otlp` to export spans; see [Observability](docs/observability.md) |
| `OTEL_METRICS_EXPORTER` | `prometheus` | Comma-separated: `prometheus` (serve `/metrics`), `otlp` (push), `none` |
| `OTEL_EXPORTER_OTLP_ENDPOINT` / `_PROTOCOL` | `http://localhost:4318` / `http/protobuf` | The OTLP collector, and `http/protobuf` or `grpc` (port 4317) |
| `OTEL_SERVICE_NAME` | `rust-service-template` | The service name on exported spans and metrics |

**Browser and service callers.** `CORS_ALLOWEDORIGINS` only decides which browser origins may read the API's responses;
it isn't access control, authentication is. Requests from other origins are still served, without CORS headers, and
tools and other services don't send `Origin` at all. Leave it unset for a service no browser calls; `.env.example` and
`compose.yaml` set the Vite dev server's origin. The session is a cookie from the Discord sign-in, which suits a web
client: a service called by other services would authenticate them another way, such as bearer tokens or mTLS, which the
template doesn't include.

## API at a glance

Every error is an RFC 9457 Problem Details body (`application/problem+json`). Its `type` says what kind of error it is;
the other members and the error items are described in [API](docs/api.md#errors).

| Status | `type` (under `https://example.com/errors/`) | When |
|---|---|---|
| 400 | `bad-request` | The request doesn't match the contract: malformed JSON, a missing field, a wrong type, an unparsable parameter, a name that's empty or over 255 characters (code points, so an emoji counts once), an empty description, a `pageSize` outside 1–100, a `page` below 1, an `Idempotency-Key` that's empty or over 255 characters, or an `If-Match` that isn't `*` or a list of entity tags |
| 401 | `unauthorized` | No valid session (`Authentication required`), or sign-in failed (`/callback`: a mismatched `state`, denied consent, a code Discord rejects) |
| 403 | `forbidden` | The user can read the resource but lacks the permission: `Forbidden: missing 'can_write' on listId=<id>` |
| 404 | `not-found` | The resource doesn't exist, the user can't read it, or the id isn't a hyphenated UUID (any case): `Todo list not found: listId=<id>` |
| 405 | `bad-request` | The path doesn't define the method; the `Allow` header lists the ones it does |
| 412 | `precondition-failed` | The `If-Match` doesn't match the resource's current version (see [Concurrent updates](docs/concurrency.md)) |
| 413 | `bad-request` | The body is over `SERVER_MAX_BODY_BYTES`, whether or not it declares its length |
| 415 | `bad-request` | The body isn't `application/json` |
| 422 | `idempotency-key-reused` | The `Idempotency-Key` was already used for a different request (see [Idempotency keys](docs/idempotency.md)) |
| 422 | `unprocessable-entity` | A rule the contract can't express, such as uniqueness or a date relative to now. The template has none yet: its field rules are in the contract, and the services check them again for callers that bypass HTTP |
| 500 | `server-error` | Anything unexpected, including a panic or a lock wait that times out. The cause is logged, never returned. |
| 502 | `bad-gateway` | Discord couldn't be reached or failed during sign-in (`/callback`) |

- **Sessions.** A request to `/api/v1` or `/sessions` without a valid session gets a 401, before routing. The service
  never redirects to `/login`; a frontend sends the user there itself ([Authentication](docs/authentication.md)).
- **Request ids.** Every response carries `X-Request-Id`. It's the client's, if the client sent a well-formed one (1–128
  of `A-Z a-z 0-9 . _ + / = -`), and a generated one otherwise. Log lines written during the request carry it too.

## Documentation

| Doc | Covers |
|---|---|
| [Architecture](docs/architecture.md) | Repositories and services, transactions, where business rules live |
| [API](docs/api.md) | The contract workflow and the generator workaround, request validation, error items, versioning |
| [Authentication](docs/authentication.md) | Discord sign-in, the session cookie and refresh, `/sessions`, logout |
| [Authorization](docs/authorization.md) | The OpenFGA model, checks, tuple cleanup, scaling the listings |
| [Background jobs](docs/background-jobs.md) | The Postgres job queue: semantics, operating it, its limits |
| [Idempotency keys](docs/idempotency.md) | Safe retries of the creates |
| [Concurrent updates](docs/concurrency.md) | Versions, `ETag` and `If-Match` |
| [Observability](docs/observability.md) | Logs, traces, metrics and health |
| [Database](docs/database.md) | Migrations, the sqlx query cache, changing the schema safely, pool size |
| [Deployment](docs/deployment.md) | The service and migrations images, shutdown, ports, health probes, limits and timeouts |
| [Testing](docs/testing.md) | Unit, integration and load tests |
| [Continuous integration](docs/ci.md) | The CI jobs, the merge queue, Dependabot and image pins |
| [Customizing](docs/customizing.md) | Renaming the template, replacing the example API, adding a feature module |

It's one of a set of templates built on the same foundations; see
[templates](https://github.com/wduncanfraser/templates).

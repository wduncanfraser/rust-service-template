# rust-service-template

A Rust web service template with an API-first (OpenAPI) design. The example domain is a small Todo API (todo lists,
and todos within them).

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
  http/               Problem Details, request ids, access log, rejection rewrite, paging parameters, Swagger UI
  authn/              sessions, signed cookies, Discord OAuth, /login /callback /sessions, POST /logout
  telemetry/          logs, traces and metrics setup, the server span and HTTP metrics, /health/* and /metrics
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
| `SERVER_MAX_BODY_BYTES` | `1048576` (1 MiB) | Largest API request body, at most 64 MiB; a larger one is a 413 |
| `SERVER_SHUTDOWN_TIMEOUT` | `15s` | How long in-flight requests may finish after SIGTERM or Ctrl-C (`90s`, `1m 30s`, `PT90S`) |
| `DATABASE_URL` | `postgres://localhost:5432/todo?sslmode=disable` | Postgres URL, without credentials |
| `DATABASE_USER` | `todo` | Database role |
| `DATABASE_PASSWORD` | `todo` | Its password (never logged) |
| `DATABASE_POOLSIZE` | `10` | Maximum pool connections |
| `DATABASE_ACQUIRETIMEOUT` | `5s` | The longest a request or job waits for a pool connection; past it the call fails (a request gets a 500, and the cause is logged) |
| `DATABASE_STATEMENTTIMEOUT` | `30s` | Postgres `statement_timeout` on every pooled connection; a statement that runs longer is cancelled, failing the call the same way |
| `OPENFGA_APIURL` | `http://localhost:8081` | OpenFGA's gRPC endpoint |
| `OPENFGA_STORENAME` | `todo` | The store to use when `OPENFGA_STOREID` is unset |
| `OPENFGA_STOREID` | unset | The store to use; set it in any shared environment |
| `JOBS_WORKERS` | `2` | [Background jobs](#background-jobs) this replica runs at once; `0` runs none |
| `JOBS_RETENTION` | `336h` | How long a dead or orphaned job is kept before it's purged (14 days) |
| `JOBS_POLL_INTERVAL` | `1s` | How long an idle job worker waits before looking for due jobs again |
| `IDEMPOTENCY_TTL` | `24h` | How long an `Idempotency-Key` is remembered; a retry after this creates again |
| `REDIS_HOST` / `REDIS_PORT` / `REDIS_PASSWORD` | `localhost` / `6379` / `valkey` | Valkey, for sessions (password never logged) |
| `CORS_ALLOWEDHOSTS` | unset | Comma-separated hosts whose `http` and `https` origins may call the API, with credentials. A wildcard is refused at startup |
| `AUTHENTICATION_SESSIONCOOKIENAME` | `example-cookie-id` | The session cookie's name |
| `AUTHENTICATION_SESSIONSIGNINGKEY` | required | Hex key that signs session cookies, at least 32 bytes (generate one with `openssl rand -hex 32`; never logged); the service won't start without it |
| `AUTHENTICATION_OAUTH_CLIENTID` / `_CLIENTSECRET` | required | The Discord application's credentials; the service won't start without them |
| `AUTHENTICATION_OAUTH_CALLBACKURL` | `http://localhost:8080/callback` | Where Discord sends the browser back; `https` makes cookies `Secure` |
| `AUTHENTICATION_OAUTH_POSTLOGINREDIRECTURL` | `http://localhost:5173` | Where the browser goes after signing in |
| `LOG_LEVEL` | `INFO` | Minimum log level, or a `tracing` filter such as `info,tower_http=debug` |
| `OTEL_TRACES_EXPORTER` | `none` | `otlp` to export spans; see [Observability](#observability) |
| `OTEL_METRICS_EXPORTER` | `prometheus` | Comma-separated: `prometheus` (serve `/metrics`), `otlp` (push), `none` |
| `OTEL_EXPORTER_OTLP_ENDPOINT` / `_PROTOCOL` | `http://localhost:4318` / `http/protobuf` | The OTLP collector, and `http/protobuf` or `grpc` (port 4317) |
| `OTEL_SERVICE_NAME` | `rust-service-template` | The service name on exported spans and metrics |

**Browser and service callers.** `CORS_ALLOWEDHOSTS` only decides which browser origins may read the API's responses; it
isn't access control, authentication is. Requests from other origins are still served, without CORS headers, and tools
and other services don't send `Origin` at all. Leave it unset for a service no browser calls; `.env.example` and
`compose.yaml` set the Vite dev server's origin. The session is a cookie from the Discord sign-in, which suits a web
client: a service called by other services would authenticate them another way, such as bearer tokens or mTLS, which the
template doesn't include.

## Running Locally

```bash
# Dependencies: Postgres, Valkey, OpenFGA; then migrations and FGA provisioning
docker compose up db valkey dbmate openfga-migrate openfga fga-provision

make run              # the service
```

Or run everything, the service included, with `docker compose up`.

The service listens on `http://localhost:8080`; the API is under `/api/v1`, and Swagger UI at `/swagger`. Compose
publishes Postgres on 5432, Valkey on 6379 and OpenFGA's gRPC API on 8081.

Signing in needs a Discord application (Discord Developer Portal → Applications) with `http://localhost:8080/callback`
as a redirect URL. Copy `.env.example` to `.env` (git-ignored), fill in the credentials, and set
`AUTHENTICATION_SESSIONSIGNINGKEY` to a new key from `openssl rand -hex 32`. Compose won't start the service without
`.env`; a local run doesn't read it, so export it first: `set -a; . ./.env; set +a`.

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

Each feature module has a `domain` module and a `repository` module of async functions, one per query, returning
`RepositoryResult<T>`. A repository function takes a `&mut PgConnection` (a pooled connection, or `&mut *tx`), so the
service decides the transaction boundary.

- **Locking.** `get_for_update` reads a row `FOR UPDATE` under a 5-second `lock_timeout`, so a contended lock becomes
  `RepositoryError::LockTimeout` instead of holding a pooled connection.
- **Writes are explicit.** A create is a plain `insert`, so an existing id is a constraint violation rather than an
  overwrite, and an update is an `update` guarded by the version read (see [Concurrent updates](#concurrent-updates)).
  There's no upsert. Both write every field of the `...ForSave` model. Business rules stay in the domain, not in SQL:
  the service applies the change to the row it read (`TodoForSave::apply` keeps an existing completion time), and which
  fields may change is the domain's rule, so the repository adds only the version increment and its guard.
- **Paged listings** run their count and page queries in `core::database::begin_read_snapshot`, a `REPEATABLE READ
  READ ONLY` transaction, so the total always agrees with the rows.
- **Queries** are `query!`/`query_as!` macros, checked at compile time. Optional filters are nullable parameters
  (`$2::bool IS NULL OR ...`); for many optional criteria, use `sqlx::QueryBuilder`, which is checked only at run time.
- **Todos are always matched on their id and their list id.** Authorization resolves a todo through its real parent
  list, whatever list id the URL names, so this match stops acting on a permitted todo through another list.

## Services

Each feature module has a `service` with one method per operation, called on behalf of a user. A service validates its
input (`core::validation`), checks permissions, and runs the repository calls in a transaction. It returns one error
enum per module (`TodoListError`, `TodoError`).

- **Checks come before the transaction**, so a pooled connection is never held across an OpenFGA call.
- **Tuple writes come inside it.** Creating a list writes its `owner` tuple before the commit; if the write fails, the
  row rolls back, so nothing is saved that nobody can reach.
- **Tuple deletes come after it.** Deleting a list or todo enqueues an `authorization.delete_tuples`
  [background job](#background-jobs) in the transaction that deletes the row; the job deletes the tuples after commit.

## Authorization

Access control is relationship-based (ReBAC), with OpenFGA. The model is `fga/authorization-model.fga`, the source of
truth:

- A user is an `owner`, `editor` or `viewer` of a todo list, which gives them `can_read`, `can_write` and `can_delete`
  on it (owner: all three; editor: read and write; viewer: read).
- A todo has no relations of its own. Its `parent_list` tuple points at its list, and it inherits the list's
  permissions. Sharing a single todo would be a model change: give `type todo` its own relations and union them with the
  inherited ones. Services check a specific resource and write tuples generically, so their code wouldn't change, except
  for one gap: deleting a list removes its todos through the database cascade, and tuple cleanup runs for the list only,
  so the todos' own relations would be left behind.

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
  delete. It reads them, then deletes in chunks of 100 (OpenFGA's limit per write): first the links pointing at the
  resource (a list's todos' `parent_list`), then the relations on it. Which links point at a type comes from the
  authorization model (every relation that may directly relate it, wildcards aside), so a relation added to
  `fga/authorization-model.fga` is cleaned up without code changes. Two limits: tuples written through a relation a
  newer model removed aren't found, and only one level is cleaned, so resources the database cascade removes with this
  one (a list's todos) keep their own tuples apart from their links to it; today a todo has none. Postgres and OpenFGA
  aren't one transaction, so the cleanup doesn't run in the request: the delete commits the row removal together with a
  [background job](#background-jobs), which runs `delete_all_tuples_for` after commit and retries it until it succeeds
  (it's idempotent). Until then the leftover tuples are harmless: listings only return resources whose rows exist, and a
  check on a deleted resource is a 404.

The store and its latest model are resolved on first use, not at startup, so the service starts while OpenFGA is down or
not yet provisioned. A failed resolution is retried by the next call; once resolved they're kept, so provisioning a new
model version takes effect at the next start.

## Background jobs

Work that must happen after a commit, or on a schedule, runs as a job: a row in the `job` table, run by workers in the
service itself (`core::jobs`). A service enqueues a job with `jobs::enqueue(&mut tx, kind, payload)` inside its own
transaction, so the job exists only if the transaction commits: no window where the change is saved but its follow-up
is lost.

- **Job kinds.** A handler's `jobs::Kind` names the kind and sets how its jobs run: `max_attempts` (default 20, written
  into each job's row at enqueue) and `timeout` (default 4 minutes). These belong to the kind, not the deployment, so
  they're code, not configuration.
- **At least once.** A worker claims a due job with a lease (`FOR UPDATE SKIP LOCKED`, so workers never claim the same
  job), runs it, and deletes it. The lease is the longest handler timeout plus a minute, so a run always times out
  before its job can be reclaimed. A worker that stops mid-run leaves the job to be reclaimed once the lease passes,
  so a handler can run more than once and must be idempotent.
- **Retries.** A failed job is retried after 2^attempts seconds (at most an hour, with jitter). After its kind's
  `max_attempts` it's dead: kept, with its `last_error`, for inspection, and never claimed again. With the one-hour
  cap, 20 attempts span about 5–9 hours; `authorization.delete_tuples` has 100, about 2–4 days, to outlast a long
  OpenFGA outage.
- **Recurring jobs.** A handler with an `interval` is recurring: it has a single row (`unique_key` = its kind), created
  at startup if absent, which the worker reschedules after each run, failed or not. Since a claim is exclusive, it
  runs once across all replicas, with no leader election.
- **Removing a job kind.** Delete its handler. Workers only claim kinds they handle, so its rows go untouched, and the
  hourly `jobs.purge_dead` job deletes them once they've been untouched for `JOBS_RETENTION` (14 days by default), as
  it does dead jobs. The wait
  keeps a rolling deploy or a rollback from losing jobs the other version still runs. To remove a schedule's row at
  once, add a migration: `DELETE FROM job WHERE unique_key = '<kind>'`.
- **Workers.** `JOBS_WORKERS` (default 2) jobs run at once per replica. `0` runs none, so some replicas can serve only
  requests; enqueueing still works. An idle worker looks for due jobs every `JOBS_POLL_INTERVAL` (default `1s`). On
  shutdown, workers finish their current jobs within `SERVER_SHUTDOWN_TIMEOUT`.
- **Observability.** Each run is a `job <kind>` span (a new trace, since a job runs outside any request), counted by
  `jobs_runs_total{kind, outcome}` (`success`, `retry`, `dead`). Failures are logged with `job_id` and `job_kind`.
  Replicas running workers sample the queue every 15 seconds into gauges per kind: `jobs_due` (due and waiting for a
  worker), `jobs_dead`, and `jobs_lag_seconds` (how long the oldest due job has waited past its `run_at`). Every such
  replica reports the same values, so aggregate them with `max`, not `sum`. Alert on a growing lag (workers can't keep
  up, or none are running) and on `increase(jobs_runs_total{outcome="dead"}[5m]) > 0`.

Times come from the database (`now()`), so replicas with skewed clocks agree on what's due. Jobs today:
`authorization.delete_tuples` (see [Authorization](#authorization)), `jobs.purge_dead` and `idempotency.purge_expired`
(see [Idempotency keys](#idempotency-keys)).

### Operating jobs

Operating jobs is SQL against the `job` table. A dead job is one whose `attempts` reached `max_attempts`; there's no
separate dead-letter queue, so retrying one is an `UPDATE`:

```sql
-- Jobs by kind: how many, and how many are dead
SELECT kind, count(*), count(*) FILTER (WHERE attempts >= max_attempts) AS dead FROM job GROUP BY kind;

-- Dead jobs of a kind, with their last error
SELECT id, payload, attempts, last_error, updated_at FROM job
WHERE kind = 'authorization.delete_tuples' AND attempts >= max_attempts ORDER BY updated_at DESC;

-- Retry a dead job once its cause is fixed (drop the id condition to retry every dead job of a kind)
UPDATE job SET attempts = 0, run_at = now(), last_error = NULL
WHERE kind = 'authorization.delete_tuples' AND id = '<id>' AND attempts >= max_attempts;

-- Discard a job
DELETE FROM job WHERE id = '<id>';
```

**This queue is intentionally minimal.** It covers what a template needs: work that must follow a commit, and a few
schedules. A service whose jobs carry real business work will likely outgrow it, and should extend or replace it to suit
its use cases. Typical additions are an explicit `state` column (with `cancelled`), an error history instead of only
`last_error`, keeping completed jobs for audit, pausing a kind, versioned payloads (a job retried days later may carry
an old shape), and an admin API or UI for inspecting, retrying and discarding jobs, behind operator authorization and
with an audit trail, never under `/api/v1`. Throughput has limits too: each worker loop claims and polls on its own, so
an idle replica runs a claim query per loop each poll interval, and slow jobs can fill every slot and starve other
kinds. At scale, use one poller per replica that claims up to its free slots in one query, per-kind concurrency limits
or separate queues, and `LISTEN`/`NOTIFY` to wake idle workers on enqueue. A dedicated queue library or a message broker
may serve better than growing this one.

## Idempotency keys

The creates (`POST /api/v1/todo-lists` and `POST /api/v1/todo-lists/{list-id}/todos`) take an optional `Idempotency-Key`
header, so a client that times out can retry without creating twice. A client sends a new unique value, such as a UUID,
for each create and the same value on each retry of it.

- **Replay.** The first request with a key creates the resource. A retry with the same key and the same request gets the
  first response back, the same status and the same bytes, and creates nothing. A request without the header behaves as
  before.
- **Same request.** A request is identified by a fingerprint: the SHA-256 of its method, path and body bytes. Reusing a
  key with another body, or on another endpoint, is a 422 (`idempotency-key-reused`) whose error item names the header.
  The body is compared byte for byte, so a retry must resend the body it sent, not re-encode it: other whitespace or
  member order is a different request.
- **Scope.** Keys belong to the signed-in user: two users' identical keys don't collide.
- **Same transaction.** The key is stored in the create's own transaction (`core::idempotency`), so the key and the
  resource commit together or not at all. A request that fails (a 404, a 500, a validation error) stores nothing, and
  its key can be retried. A retry that arrives while the first request is still running waits for it to commit, then
  gets its response; the wait holds a pooled database connection.
- **Expiry.** A key is remembered for `IDEMPOTENCY_TTL` (default `24h`); after that it's new again. The hourly
  `idempotency.purge_expired` job deletes expired keys.
- **Order.** Validation and the authorization check run before the key is looked at, as for any create, so a retry after
  the user lost access to the list is a 404, not a replay.

A service makes a create idempotent by running it through `Idempotency::run` inside its transaction, which replays a
stored response or runs the create and stores its response. Its handler builds the
`idempotency::Request` from the header (`http::idempotency::request`) and turns a replay back into its response
(`http::idempotency::replayed`).

## Concurrent updates

Todo lists and todos carry a `version`: 1 when created, and one higher after each update. Reads, updates and creates
return it in the body and as a strong `ETag` (`"3"`). The updates and deletes (`PUT` and `DELETE` on
`/api/v1/todo-lists/{list-id}` and `/api/v1/todo-lists/{list-id}/todos/{todo-id}`) take an optional `If-Match` header,
so two clients editing the same resource can't silently overwrite each other.

- **Use.** Send the `ETag` of the version the client last read (or `"<version>"` from a listing). If the resource has
  changed since, nothing is written and the response is a 412 (`precondition-failed`): read it again, reapply the
  change, and retry. `*` requires only that the resource exists. Without `If-Match` the change applies whatever the
  version, so the last write wins.
- **Comparison.** Strong (RFC 9110): a weak tag (`W/"3"`) never matches. A list of tags matches if any one does. A
  malformed header is a 400.
- **Order.** The authorization check comes first, then existence, then the version: a caller without access gets the 404
  or 403 they'd get anyway, never a 412.
- **How.** The service reads the row `FOR UPDATE`, compares its version with `If-Match`, applies the change in the
  domain, and writes it with `UPDATE ... SET version = version + 1 WHERE id = $1 AND version = $2`. The lock makes the
  comparison hold until the write; the version in the `WHERE` is a guard, so a write path that skips the lock fails (a
  500) instead of losing an update. A delete with `If-Match` reads under lock and compares the same way.
- **Creates.** A 201 carries the new resource's `ETag`. An idempotent replay carries the `ETag` of the stored body,
  which may be stale by then; using it gets a 412.

## Authentication

Users sign in with Discord (OAuth 2.0 authorization code flow, scope `identify`). The session lives in Valkey; the
browser holds only its id, signed.

- **`GET /login`** generates a random `state`, binds it to the browser with a 10-minute `oauth_state` cookie
  (`HttpOnly`, `SameSite=Lax` so it survives the redirect back from Discord), and redirects to Discord.
- **`GET /callback`** clears that cookie and checks the returned `state` against it before anything else, which stops
  login CSRF. It then exchanges the code, looks the user up, stores the session, sets the session cookie and redirects
  to `AUTHENTICATION_OAUTH_POSTLOGINREDIRECTURL`. A mismatched `state`, denied consent (`error`, no `code`) or a code
  Discord rejects is a 401 Problem Details; a Discord outage or server error is a 502.
- **`POST /logout`** deletes the session and the cookie, and answers 204, with or without a session. It's a POST so
  another site can't sign a user out: `SameSite=Lax` sends the cookie on a cross-site GET navigation, not on a POST. A
  frontend calls it with `fetch` and then routes the user itself.
- **`GET /sessions`** lists the signed-in user's live sessions as `{userId, expiration}`. Tokens never leave the server.

Sessions expire with the user's token. The cookie holds the session id, signed with `AUTHENTICATION_SESSIONSIGNINGKEY`.

`/api/v1` and `/sessions` require a session: `authn::require_session` answers 401 without a valid one, and
within a day of expiry refreshes the tokens and re-issues the cookie. Handlers read the user with
`authn::current_user()`.

## Observability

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
- **Kubernetes probes.** Point the `livenessProbe` at `/health/live`, and the `readinessProbe` (and a `startupProbe`, if
  you use one) at `/health/ready`. A Postgres, Redis or OpenFGA outage then takes replicas out of the load balancer
  instead of restarting them, which wouldn't bring the dependency back. Database waits are bounded too
  (`DATABASE_ACQUIRETIMEOUT`, `DATABASE_STATEMENTTIMEOUT` in [Configuration](#configuration)), so requests fail fast
  while Postgres is down rather than queueing. A statement that's long by design, such as a backfill run as a job,
  raises its own limit inside its transaction (`SET LOCAL statement_timeout = '10min'`) instead of loosening the default
  for every request.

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

`tests/integration/observability.rs` checks that a request's Postgres, Redis and OpenFGA spans share its trace, that
consecutive requests get separate traces, and that an incoming `traceparent` is continued.

## Container

The `Dockerfile` builds a release binary and copies it into `gcr.io/distroless/cc-debian13:nonroot` (no shell or
package manager, non-root). It checks queries against `.sqlx/`, so it needs no database. Dependencies compile in their
own [cargo-chef](https://github.com/LukeMathWalker/cargo-chef) layer, so a code change rebuilds only the service.

## Continuous Integration

`.github/workflows/delivery.yml` runs:

- yamllint, actionlint and the Redocly contract lint;
- the API [breaking-change check](#api-versioning) against `main`;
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

Merges go through a [Mergify](https://mergify.com/) merge queue (`.mergify.yml`): each PR is re-tested against the
latest `main` before it lands. Dependabot PRs that state a patch or minor update queue automatically once green; major
updates, updates without that metadata (such as compose image bumps) and all other PRs are queued with
`@mergifyio queue`. The queue needs the Mergify GitHub App installed on the repository
([GitHub Marketplace](https://github.com/marketplace/mergify)); without it, `.mergify.yml` is inert and PRs merge by
hand.

Container images are pinned in `compose.yaml` and the Dockerfiles, which Dependabot updates (the contract tooling image
`redocly/cli` too, as a `compose.yaml` service under a `tools` profile that `docker compose up` never starts;
`contracts/lint.sh` and `contracts/build.sh` read its tag from there), and copied into integration tests (`tests/`) and
the workflow's `services:`, which it can't see. `scripts/check-image-pins.sh` fails CI (`lint-image-pins`) when a copy's
tag differs. On Dependabot PRs, `.github/workflows/dependabot-fixups.yml` runs it with `--fix` and pushes the result to
the PR branch, so CI tests the new image. It pushes with a token stored as the Dependabot secret `DEPENDABOT_PUSH_TOKEN`
(Settings → Secrets and variables → Dependabot; a fine-grained token with **Contents: read and write** on this repo),
because a push made with the default `GITHUB_TOKEN` doesn't re-run CI. Without the secret the workflow skips with a
warning; run `scripts/check-image-pins.sh --fix` on the PR branch and push instead.

## API versioning

The API is versioned by path: `/api/v1` is the published version. Within a version, changes must be backward compatible:

- **Allowed:** new endpoints, new optional request fields and parameters, new response fields, and new enum values.
  Clients must ignore response fields they don't know and tolerate enum values they don't know.
- **Breaking:** removing or renaming anything, making a request field or parameter required, tightening a constraint (a
  shorter `maxLength`, a narrower pattern), changing a type, or removing an enum value.

CI enforces this. The `api-breaking-changes` job compares each PR's bundled contract (`api/openapi/todo.yaml`) with
`main` using [oasdiff](https://github.com/oasdiff/oasdiff), and fails on a breaking change; possible breaks it isn't
sure of are reported as warnings. To run the same check locally:

```bash
git show origin/main:api/openapi/todo.yaml > /tmp/base.yaml
docker run --rm -v /tmp:/base -v "$PWD":/spec -w /spec tufin/oasdiff \
  breaking /base/base.yaml api/openapi/todo.yaml --fail-on ERR
```

A breaking change ships as a new path version (`/api/v2`), served alongside `v1`. Mark the operations it replaces
`deprecated: true` in the contract, and have their responses carry the `Deprecation`
([RFC 9745](https://www.rfc-editor.org/rfc/rfc9745)) and `Sunset` ([RFC 8594](https://www.rfc-editor.org/rfc/rfc8594))
headers, so clients see the date `v1` goes away. Remove `v1` only after that date. That removal is the one intended
break: it's coordinated with the API's clients, and merged by a repository admin overriding the check. The template
ships no `v2` and no deprecation headers; these are the steps to follow when one is needed.

`info.version` in the contract is its semantic version: bump the minor version for an additive change and the patch
version for a documentation-only one, in the same PR.

## API Behavior

Every error is RFC 9457 Problem Details (`application/problem+json`): `type`, `title` (the status text), `status`,
`detail`, `instance` (`urn:request:<request id>`) and, on a 400 or 422, `errors`.

| Status | `type` (under `https://example.com/errors/`) | When |
|---|---|---|
| 400 | `bad-request` | The request breaks the spec: malformed JSON, an unparsable parameter, a missing field, a wrong type, a name that's empty or over 255 characters, an empty description, a `pageSize` outside 1–100, an `Idempotency-Key` that's empty or over 255 characters, or an `If-Match` that isn't `*` or a list of entity tags |
| 401 | `unauthorized` | No valid session (`Authentication required`), or sign-in failed (`/callback`) |
| 403 | `forbidden` | The user can read the resource but lacks the permission: `Forbidden: missing 'can_write' on listId=<id>` |
| 404 | `not-found` | The resource doesn't exist, the user can't read it, or the id isn't a hyphenated UUID (any case): `Todo list not found: listId=<id>` |
| 405 | `bad-request` | The path doesn't define the method; the `Allow` header lists the ones it does |
| 413 | `bad-request` | The body is over `SERVER_MAX_BODY_BYTES`, whether or not it declares its length |
| 412 | `precondition-failed` | The `If-Match` doesn't match the resource's current version (see [Concurrent updates](#concurrent-updates)) |
| 415 | `bad-request` | The body isn't `application/json` |
| 422 | `unprocessable-entity` | A rule the spec can't express, such as uniqueness or a date relative to now. The template has none yet: its field rules are in the spec, and the services check them again for callers that bypass HTTP |
| 422 | `idempotency-key-reused` | The `Idempotency-Key` was already used for a different request (see [Idempotency keys](#idempotency-keys)) |
| 500 | `server-error` | Anything unexpected, panics included. The cause is logged, never returned. |
| 502 | `bad-gateway` | Discord couldn't be reached or failed during sign-in (`/callback`) |

Requests are checked against the spec by the generated router before any handler runs; a middleware
(`http::contract`) rewrites its rejections into the shape above. Lock timeouts are 500s too.

`errors` lists what's wrong, one item per error. Each item has a machine-readable `code` and a human-readable `detail`,
and names its source: `pointer` (an RFC 6901 JSON Pointer into the request body; `""` is the whole body), `parameter` or
`header`. The `ErrorItem` schema in the contract lists the codes. A 400's `detail` is `The request doesn't match the API
specification` and its items have a fixed `detail` per code, in the service's own words: the router's message is logged,
never returned. A 422's items carry the rule's own message.

```json
{"type": "https://example.com/errors/bad-request", "title": "Bad Request", "status": 400,
 "detail": "The request doesn't match the API specification", "instance": "urn:request:…",
 "errors": [{"pointer": "/name", "code": "INVALID_SIZE", "detail": "Does not meet the length constraint."}]}
```

An empty description is the exception: the generated validator checks a nullable string as either a string or null,
and reports only that neither matched, so its item is `GENERIC_VALIDATION_ERROR` (`Is invalid.`).

A request to `/api/v1` or `/sessions` without a valid session gets a 401, checked before the route, so an unknown path
or wrong method is a 401 too. A frontend sends the user to `/login` itself; a redirect would take its `fetch` into
Discord's login page.

Every response carries `X-Request-Id`: the client's, if it sent a well-formed one (1–128 of `A-Z a-z 0-9 . _ + / = -`),
otherwise a generated one. Every log line written during the request carries it (on the server span), including the
access log line each request ends with.

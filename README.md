# rust-service-template

A Rust web service template with an API-first (OpenAPI) design. The example domain is a small Todo API (todo lists,
and todos within them).

> **Status: in progress.** The workspace, code generation, configuration, container, CI and the data layer
> (repositories, with integration tests) are in place. Every API operation still answers **501 Not Implemented**:
> services, authentication, authorization and observability come next.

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
- **Migrations:** [dbmate](https://github.com/amacneil/dbmate), shipped as a migrations image (`db/Dockerfile`).
- **Logging:** `tracing` with JSON output.
- **Tests:** unit tests next to the code; integration tests against real containers with
  [testcontainers](https://github.com/testcontainers/testcontainers-rs).
- **Toolchain:** Rust 1.100.1, pinned in `rust-toolchain.toml`.

## Layout

```text
api/                  todo-api crate: code generated from the spec (never edit api/src/generated/)
  openapi/todo.yaml   the bundled spec, built from contracts/
src/                  the service
  core/               shared building blocks: connection pool, paging, repository and service errors,
                      validation, authorization
  todo_list/, todo/   feature modules: domain types, repositories and services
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
| `SERVER_SHUTDOWN_TIMEOUT` | `15s` | How long in-flight requests may finish after SIGTERM or Ctrl-C |
| `DATABASE_URL` | `postgres://localhost:5432/todo?sslmode=disable` | Postgres URL, without credentials |
| `DATABASE_USER` | `todo` | Database role |
| `DATABASE_PASSWORD` | `todo` | Its password (never logged) |
| `DATABASE_POOLSIZE` | `10` | Maximum pool connections |
| `OPENFGA_APIURL` | `http://localhost:8081` | OpenFGA's gRPC endpoint |
| `OPENFGA_STORENAME` | `todo` | The store to use when `OPENFGA_STOREID` is unset |
| `OPENFGA_STOREID` | unset | The store to use; set it in any shared environment |
| `LOG_LEVEL` | `INFO` | Minimum log level, or a `tracing` filter such as `info,tower_http=debug` |

## Running Locally

```bash
make run              # the service alone
docker compose up     # the service plus Postgres, Valkey, OpenFGA, migrations and FGA provisioning
```

The service listens on `http://localhost:8080`; the API is under `/api/v1`. Compose publishes Postgres on 5432 and
OpenFGA's gRPC API on 8081.

Store names aren't unique in OpenFGA. Without `OPENFGA_STOREID`, the service looks the store up by name and fails to
start if no store, or more than one, has that name. Provisioning (`fga/provision`) creates exactly one `todo` store, so
the name works locally; set the id anywhere else.

## Build & Test Commands

```bash
make build             # compile the workspace
make test              # unit tests
make test-integration  # integration tests (Docker: Postgres via Testcontainers)
make lint              # rustfmt check + clippy with warnings as errors (make lint-fix to apply fixes)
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

## Testing

- **Unit tests** sit next to the code and need nothing external (`make test`).
- **Integration tests** (`tests/integration/`, `make test-integration`) need Docker. They use their own runner
  (`harness = false`, with libtest-mimic), because they share containers. `main` starts Postgres and OpenFGA once. It
  migrates a template database with the migrations image (built from `db/`), and provisions OpenFGA with the
  provisioning image (built from `fga/provision/`). Each test then gets its own database cloned from the template, so
  tests run in parallel and never see each other's rows. They share the OpenFGA store, so they use fresh ids and users.
  When the run ends, the containers are removed. Filtering and output work as with `cargo test`.

To add an integration test, write an `async fn name(cx: TestContext)` in a module under `tests/integration/` and list it
in that module's `tests![...]`. `TestContext` has the test's `pool`, the `authorization` service, and constructors for
the services.

## Container

The `Dockerfile` builds a release binary on `rust:<version>-slim-trixie` and copies it into
`gcr.io/distroless/cc-debian13:nonroot`: glibc and libgcc only, no shell or package manager, running as a non-root
user. The build uses the toolchain in `rust-toolchain.toml`, installing it if the base image is older, and checks
queries against `.sqlx/`, so it needs no database.

## Continuous Integration

`.github/workflows/delivery.yml` runs:

- yamllint, actionlint and the Redocly contract lint;
- rustfmt and clippy (warnings are errors);
- unit and integration tests;
- API codegen drift: re-bundle the contracts, regenerate, then `git diff`;
- DB drift: run the migrations image against Postgres (re-dumping `db/schema.sql`), check `.sqlx/` against the
  migrated schema with `cargo sqlx prepare --check`, then `git diff`;
- image pin drift: `scripts/check-image-pins.sh`;
- Docker builds of the service and migrations images, each with a Trivy scan.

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

- **Requests are validated against the spec before any handler runs.** Malformed JSON or an unparsable parameter is a
  400, an unsupported content type a 415, and a schema violation (missing field, wrong type, `minLength`, a `pageSize`
  outside 1–100) a 422. These responses are `application/problem+json`, and they name the field location, never the
  submitted value.

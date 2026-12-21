# Parity with ktor-koin-template

This template is a Rust port of [ktor-koin-template](https://github.com/wduncanfraser/ktor-koin-template), alongside
[go-service-template](https://github.com/wduncanfraser/go-service-template). All three serve the **same API on the same
database schema**, so a frontend, load test or database built against one works with the others. This file is for
people maintaining the templates. If you forked this one to build a service, delete it.

The port is in progress: see "Not yet ported".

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
| Merge queue | `.mergify.yml` | `.mergify.yml` |
| Dependabot fixups | `.github/workflows/dependabot-fixups.yml` (image pins only) | same file, plus the lockfile |

The files were copied from go-service-template and match Go byte for byte, except `.yamllint.yml` (it ignores
`target/` and `.tools/` instead of `bin/`) and a Go-specific comment in `.mergify.yml`. Environment variables use the same names and defaults (`SERVER_PORT`,
`SERVER_SHUTDOWN_TIMEOUT` and `LOG_LEVEL` as in Go). Compose has the same services and images. It publishes OpenFGA's gRPC port (8081) instead of its HTTP port, since
the Rust client uses gRPC; `OPENFGA_APIURL` therefore points at the gRPC endpoint.

## Behavioral differences

The last column says whether Kotlin should change to match; "No" marks a deliberate difference.

| Behavior | Rust | Kotlin | Backport to Kotlin? |
|---|---|---|---|
| Schema violations (missing field, wrong type, empty `name`, `pageSize` out of range) | 422, from the generated request validation | 400 for missing fields and paging, 422 for an empty `name` | Undecided |
| Request-validation Problem Details | the generator's shape: `code`, and `errors` as a list of `{code, location, message}`; no `detail` or `instance` | `detail`, `instance`, and `errors` as a map of field → messages | No: Rust should change. Rewrite the generator's errors into the contract's shape in a response middleware. |
| Every operation | 501 placeholder | implemented | No: temporary |

Go returns 400 for every schema violation, empty `name` included.

## Code generation

openapi-to-rust generates from a copy of the spec with `ProblemDetails` renamed to `ApiProblem`, because the generator's
own validation type shadows that name ([openapi-to-rust#140](https://github.com/gpu-cli/openapi-to-rust/issues/140)).
The wire format is the same in all templates; only the Rust type name differs. Don't rename the shared schema to avoid
this: it changes the generated code in the other templates and in `e2e/`.

The generated trait methods receive only the parsed parameters, not the request. Authentication will run as axum
middleware, which hands the session's user to the service layer through a `tokio::task_local!`.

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
- **Atomic tuple writes.** All three write tuples inside the database transaction. In Rust a failed write returns
  early with `?`, which drops the uncommitted transaction and so rolls it back.

## Not yet ported

- The API handlers for the feature modules, and the problem-details mapping of service errors.
- Sessions in Valkey and Discord OAuth.
- Health checks, metrics and OpenTelemetry tracing.
- HTTP-level integration tests, a Valkey container, and coverage upload to Codecov.
- Swagger UI.
- CORS.

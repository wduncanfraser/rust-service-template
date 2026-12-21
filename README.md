# rust-service-template

A Rust web service template with an API-first (OpenAPI) design. The example domain is a small Todo API (todo lists,
and todos within them).

> **Status: scaffold.** The workspace, code generation, configuration, container and CI are in place. Every API
> operation currently answers **501 Not Implemented**; persistence, authentication, authorization and observability
> come next.

This template has Kotlin and Go siblings that serve the same API on the same schema. See
[docs/kotlin-parity.md](docs/kotlin-parity.md) if you maintain them; delete that file if you don't.

## Tech Stack

- **HTTP:** [axum](https://github.com/tokio-rs/axum) 0.8 on Tokio.
- **API code generation:** [openapi-to-rust](https://github.com/gpu-cli/openapi-to-rust) generates the request and
  response types, one trait per tag, and an axum router that validates requests against the spec.
- **Migrations:** [dbmate](https://github.com/amacneil/dbmate), shipped as a migrations image (`db/Dockerfile`).
- **Logging:** `tracing` with JSON output.
- **Toolchain:** Rust 1.100.1, pinned in `rust-toolchain.toml`.

## Layout

```text
api/                  todo-api crate: code generated from the spec (never edit api/src/generated/)
  openapi/todo.yaml   the bundled spec, built from contracts/
src/                  the service: config, router, API implementations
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
| `LOG_LEVEL` | `INFO` | Minimum log level, or a `tracing` filter such as `info,tower_http=debug` |

## Running Locally

```bash
make run              # the service alone
docker compose up     # the service plus Postgres, Valkey, OpenFGA, migrations and FGA provisioning
```

The service listens on `http://localhost:8080`; the API is under `/api/v1`.

## Build & Test Commands

```bash
make build             # compile the workspace
make test              # unit tests
make lint              # rustfmt check + clippy with warnings as errors (make lint-fix to apply fixes)
make generate-api      # regenerate api/src/generated from api/openapi/todo.yaml
make contracts-lint    # lint contracts/ (Docker)
make contracts-build   # bundle contracts/ → api/openapi/todo.yaml (Docker)
cargo test config::    # tests in one module
```

## Code Generation

Generated code is committed, and CI fails if it drifts. Edit `contracts/todo/`, then run `make contracts-build`
followed by `make generate-api`. Never edit `api/openapi/todo.yaml` or `api/src/generated/`.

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

## Container

The `Dockerfile` builds a release binary on `rust:<version>-slim-trixie` and copies it into
`gcr.io/distroless/cc-debian13:nonroot`: glibc and libgcc only, no shell or package manager, running as a non-root
user. The build uses the toolchain in `rust-toolchain.toml`, installing it if the base image is older.

## Continuous Integration

`.github/workflows/delivery.yml` runs:

- yamllint, actionlint and the Redocly contract lint;
- rustfmt and clippy (warnings are errors);
- unit tests;
- API codegen drift: re-bundle the contracts, regenerate, then `git diff`;
- schema dump drift: run the migrations image against Postgres, then `git diff` on `db/schema.sql`;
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

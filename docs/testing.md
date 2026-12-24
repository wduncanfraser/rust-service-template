# Testing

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

## Load testing

`e2e/` holds a k6 load test. It needs a session cookie; see [`e2e/README.md`](../e2e/README.md).

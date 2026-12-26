# Testing

The template has unit tests, integration tests against real dependencies, and a load test.

## Unit tests

Unit tests sit next to the code and need nothing external: `make test`.

## Integration tests

Integration tests (`tests/integration/`) run the whole service against real Postgres, Valkey and OpenFGA:
`make test-integration`. Docker must be running.

- **Own runner.** They use their own runner (`harness = false`, with libtest-mimic), because they share containers.
  Filtering and output work as with `cargo test`.
- **Containers.** `main` starts Postgres, Valkey and OpenFGA once per run, and removes them when the run ends. It
  migrates a template database with the migrations image (built from `db/`), and provisions OpenFGA with the
  provisioning image (built from `fga/provision/`).
- **Isolation.** Each test gets its own database, cloned from the template, so tests run in parallel and never see each
  other's rows. They share the OpenFGA store and Valkey, so they use fresh ids and users.
- **No Discord.** A stand-in for Discord's token and identity endpoints runs on a local port, so sign-in and session
  refresh run without Discord.
- **Tracing.** `tests/integration/observability.rs` checks that a request's Postgres, Redis and OpenFGA spans share its
  trace, that consecutive requests get separate traces, and that an incoming `traceparent` is continued.
- **Layout.** A file covers one area, such as todo lists, sessions or jobs. Its `tests! { ... }` lists the tests in
  groups, each an endpoint or topic. A test is one behaviour, its function named as a sentence that reads after the
  group: `todo_list_api::update::clears_description_with_null`.
- **Running part of the suite.** A filter matches any part of a name, so it selects a file, a group or one test:

  ```bash
  cargo test --test integration todo_list_api::update
  cargo test --test integration -- --list   # every test's name
  ```

To add an integration test:

1. Write an `async fn name(cx: TestContext)` in a module under `tests/integration/`.
2. List it in a group of that module's `tests! { ... }`.

`TestContext` has the test's `pool`, the `authorization` service, and constructors for the services. For HTTP tests,
`cx.signed_in(user)` returns a client with a stored session, and `cx.anonymous()` one without. Requests go through the
whole router in process, with no port.

## Load testing

`e2e/` holds a k6 script that runs a fixed create, read, update and delete workload and cleans up after itself. It can
run each virtual user as its own user, from sessions that `e2e/seed-sessions.sh` writes into Redis, or every virtual
user as you, from your own session cookie. See [`e2e/README.md`](../e2e/README.md).

```bash
cd e2e
SESSION_SIGNING_KEY="<hex signing key>" ./seed-sessions.sh 500
k6 run -e SESSIONS_FILE=sessions.json load-test.ts
./seed-sessions.sh --clean
```

On a local `docker compose up`, OpenFGA uses the most CPU in the stack, then Postgres, then the service.
[Authorization](authorization.md#listing) describes a listing strategy that needs less of OpenFGA.

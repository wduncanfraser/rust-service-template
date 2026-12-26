# Customizing

How to make the template your own service: renaming it, replacing the example todo API, and adding a feature module.

## Renaming

The template's names appear in a few groups. Change each group together.

- **The package name**, `rust-service-template` (the crate `rust_service_template`): `Cargo.toml`, the `Dockerfile` and
  `.dockerignore` (the binary's name), the default trace service name in `src/telemetry/`, the image tags in
  `delivery.yml`'s `docker-build` job, and every `use rust_service_template::` in `src/main.rs` and the tests.
  `git grep -n -e rust-service-template -e rust_service_template` lists them.
- **The Problem type URLs**, `https://example.com/errors/...`: `src/http/problem.rs`, `docs/api.md`, the README, and the
  tests that check them. Point them at a page you host.
- **The database**, `todo`: the database and the role the service connects as. They're set together in
  `db/dev/init-db.sh` (compose), the role migration `db/migrations/20250719163501_role_setup.sql`, compose's
  `DATABASE_URL`, the defaults in `src/config.rs`, `scripts/prepare-queries.sh`, `delivery.yml`, and the integration
  tests' containers. Rename the role in a new migration, not by editing the old one, if any database already has it.
- **The OpenFGA store**, `todo`: `OPENFGA_STORENAME`. The service looks the store up by this name, and compose's
  `fga-provision` creates it under the same variable, so setting it in `.env` is enough.
- **The contract**, `contracts/todo/` and its bundle `api/openapi/todo.yaml`: `git grep -n todo.yaml` lists what names
  it (the Makefile, `api/openapi-to-rust.toml`, the `api-breaking-changes` job). That job compares the bundle with
  `main`'s, so the PR that renames it fails the check once (see the next section).

## Replacing the example API

The todo lists and todos are an example. Replacing them removes their endpoints, which is a breaking change, so the PR
that does it fails the `api-breaking-changes` check, and with it `required-pr-checks`. That's expected for this one PR:
merge it with an administrator's override. From then on, the check compares changes with your own API.

Remove the example the same way you'd add a module (below), in reverse: its contract paths, its module, its wiring, its
OpenFGA types, and a migration that drops its tables.

## Adding a feature module

Follow `src/todo_list/` as the example. A module that owns a resource needs:

1. **The contract.** Add its paths under `contracts/todo/paths/`, reference them from `contracts/todo/openapi.yaml`,
   then run `make contracts-build` and `make generate-api`.
2. **The table.** Add a migration ([Database](database.md)), apply it, write the module's queries, and run
   `make generate-db`.
3. **Authorization.** Add the type to `fga/authorization-model.fga`, and variants to `ResourceType` and `Resource`
   (`src/core/authorization/mod.rs`). [Authorization](authorization.md) covers the model.
4. **The module.** A module with `api.rs` (the handler implementing the generated trait), `domain.rs`, `repository.rs`
   and `service.rs`, declared in `src/lib.rs`, as `src/todo_list/` is.
5. **Wiring.** Add the handler to `AppState` and build it in `src/app.rs`, and pass it to the generated `build_router`
   there. A job handler the module owns goes in the worker's handler list in `app.rs` ([Background
   jobs](background-jobs.md)).
6. **Tests.** Each integration test gets its own database, cloned from a migrated one, so a new table needs nothing
   there.

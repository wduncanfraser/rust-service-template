# Database

The schema is managed with migrations, and sqlx checks every query against it when the code compiles.

## Migrations

Migrations are SQL files in `db/migrations/`, run by [dbmate](https://github.com/amacneil/dbmate). dbmate keeps a dump
of the schema in `db/schema.sql`; commit it with the migration.

To change the schema or a query:

1. Create a migration with `dbmate new <name>`, or edit a query in a repository.
2. Start a migrated database: `docker compose up db dbmate`. Applying a migration also rewrites `db/schema.sql`.
3. Run `make generate-db`. It rewrites `.sqlx/`, the query metadata the sqlx macros check queries against. Commit it.

Builds always use that metadata (`SQLX_OFFLINE` in `.cargo/config.toml`), never a live database, so a query missing from
it fails to compile.

How repositories write queries is in [Architecture](architecture.md#queries).

In an environment, migrations run from a versioned image before the new service version starts; see
[Deployment](deployment.md#migrations-image).
